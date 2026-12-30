//! The loads. Each runs in its own process, started by the engine as `mogaki load <name> ...`,
//! so that one that hangs or crashes can be named and doesn't take the others down.
//!
//! A load talks to the engine by printing one JSON object per line:
//!
//! | `type`     | meaning                                                   | other fields |
//! |------------|-----------------------------------------------------------|--------------|
//! | `ready`    | set-up is done, the load is running                       | `info` |
//! | `progress` | at least once a second while running                      | `speed` (0: the card doesn't answer) |
//! | `segment`  | a new part of the load is about to start (Core only)      | what is needed to repeat that part |
//! | `error`    | wrong data was found                                      | `count`, `what`, `details` |
//! | `counted`  | a wrong frame, when the test goes on after errors (Core)  | as `error`, without `count` |
//! | `stuck`    | the load is waiting on the driver and can't go on         | `what` |
//! | `fatal`    | the load can't run; it exits right after                  | `kind`, `reason`, `msg` |
//! | `done`     | the load stopped because it was asked to                  | |
//!
//! Other fields of `progress` are for running a load on its own, and aren't saved. A `progress` without `speed` is a
//! sign of life and nothing else: the Core load sends it when the card doesn't answer while the load prepares itself.
//! An `error` or `counted` of the Core load also has the frame (`frame`), the seconds since this part of it began
//! (`into_secs`) and the core clock (`mhz`).
//!
//! `fatal` kinds: `unavailable` (can't run: something is missing on this PC, the driver has no memory or no encoder
//! session left for it, or it refused the first work that the load gave the card), `driver_error` (the driver
//! refused or failed GPU work for another reason), `unreproducible` (too few of the reference recordings agreed).
//! Only `driver_error` counts as an error of the card.
//!
//! The texts `what` and `msg` go into the run file. `reason` is the name of one of `crate::text::Reason`, which is
//! what the user is told.
//!
//! The engine asks a load to stop by closing its input. That also happens if the engine dies. The load then checks
//! the work it has under way, reports what it finds, and prints `done`. Ending without `done` counts as a crash.
//! The engine answers each `segment` with one byte on the load's input, once the message is on disk.

pub mod core;
pub mod fake;
pub mod sys;
pub mod video;
pub mod xbar;

use crate::nv::cuda;
use crate::nv::nvml::Sensors;
pub use crate::text::Reason;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

static STOP: AtomicBool = AtomicBool::new(false);
/// Bytes the engine has sent: one for each `segment` message it has saved.
static ANSWERS: AtomicU64 = AtomicU64::new(0);

/// Entry point of a load process. Never returns.
pub fn run(name: &str, args: &[String]) -> ! {
    crate::os::child_setup();
    std::thread::spawn(|| {
        // Count the engine's answers until it closes this process's input, or ends.
        let mut buf = [0u8; 64];
        let mut stdin = std::io::stdin();
        while let Ok(n @ 1..) = stdin.read(&mut buf) {
            ANSWERS.fetch_add(n as u64, Ordering::Relaxed);
        }
        STOP.store(true, Ordering::Relaxed);
    });
    let result = match name {
        "core" => core::run(args),
        "xbar" => xbar::run(),
        "sys" => sys::run(),
        "video" => video::run(args),
        "video-ref" => video::record_references(args),
        "fake" => fake::run(args),
        _ => Err(Fatal::could_not_start(format!("unknown load {name}"))),
    };
    leave(result)
}

/// Reports how the load ended and exits, without waiting for its other threads.
fn leave(result: Result<(), Fatal>) -> ! {
    match result {
        Ok(()) => {
            emit(json!({"type": "done"}));
            std::process::exit(0)
        }
        Err(f) => {
            emit(json!({"type": "fatal", "kind": f.kind, "reason": f.reason.map(Reason::key), "msg": f.msg}));
            std::process::exit(3)
        }
    }
}

/// Whether neither NVML nor CUDA finds an NVIDIA card. False for pretend loads and with `STRESS_ANY_CARD`, which
/// don't need one.
pub fn no_card() -> bool {
    let needed = !crate::variables::FAKE.is_set() && !crate::variables::ANY_CARD.is_set();
    needed && Sensors::open().is_err() && cuda::finds_no_card()
}

/// Opens Vulkan. On Windows only from System32: `ash::Entry::load` would first take a `vulkan-1.dll` that lies beside
/// the program, such as in a downloads folder.
///
/// # Safety
pub unsafe fn vulkan() -> Result<ash::Entry, Fatal> {
    let missing = |e: String| Fatal::unavailable(Reason::NoVulkan, format!("Vulkan isn't installed ({e})"));
    let library = crate::os::open_library(crate::os::VULKAN).map_err(missing)?;
    let get_instance_proc_addr = *library.get(b"vkGetInstanceProcAddr\0").map_err(|e| missing(e.to_string()))?;
    Ok(ash::Entry::from_static_fn(ash::StaticFn { get_instance_proc_addr }))
}

/// How many times Vulkan is asked for a list before one that is still incomplete counts as none.
const LIST_TRIES: usize = 5;

/// Why Vulkan gave no list.
#[derive(Debug, PartialEq)]
pub struct NoList {
    /// Vulkan's last answer.
    pub answer: ash::vk::Result,
    /// Whether the list was asked for `LIST_TRIES` times and was incomplete each time.
    pub at_every_try: bool,
}

impl std::fmt::Display for NoList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.answer)?;
        if self.at_every_try { write!(f, ", {LIST_TRIES} times in a row") } else { Ok(()) }
    }
}

/// A list that Vulkan gives in two answers: how many entries it has, and the entries. `ask` is that question. It gets
/// where the number is, and room for that many entries, or no room when only the number is asked for.
///
/// Vulkan answers "incomplete" if the list grew between the two questions, and both are then asked again. Software
/// between the program and the driver can answer so every time. After a few tries that counts as no list, since
/// asking again would never end.
pub fn vulkan_list<T: Clone + Default>(mut ask: impl FnMut(&mut u32, *mut T) -> ash::vk::Result) -> Result<Vec<T>, NoList> {
    use ash::vk;
    for _ in 0..LIST_TRIES {
        let mut count = 0u32;
        ask(&mut count, std::ptr::null_mut()).result().map_err(|answer| NoList { answer, at_every_try: false })?;
        let mut list = vec![T::default(); count as usize];
        match ask(&mut count, list.as_mut_ptr()) {
            vk::Result::SUCCESS => {
                list.truncate(count as usize);
                return Ok(list);
            }
            vk::Result::INCOMPLETE => {}
            answer => return Err(NoList { answer, at_every_try: false }),
        }
    }
    Err(NoList { answer: vk::Result::INCOMPLETE, at_every_try: true })
}

/// The cards that Vulkan lists. No list counts as no card, which leaves the load out.
///
/// # Safety
/// `instance` must still be there.
pub unsafe fn vulkan_cards(instance: &ash::Instance) -> Result<Vec<ash::vk::PhysicalDevice>, Fatal> {
    let ask = instance.fp_v1_0().enumerate_physical_devices;
    vulkan_list(|count, cards| ask(instance.handle(), count, cards)).map_err(|e| Fatal::unavailable(Reason::NoCard, format!("Vulkan found no cards ({e})")))
}

/// Why a load gave up.
pub struct Fatal {
    pub kind: &'static str,
    /// For a load that can't run: the reason the user is told. None for a driver error.
    pub reason: Option<Reason>,
    /// What was found, in full, for the run file.
    pub msg: String,
}

impl Fatal {
    /// The load can't run here. A message that names a shortage overrides `reason`.
    pub fn unavailable(reason: Reason, msg: impl Into<String>) -> Fatal {
        let msg = msg.into();
        Fatal { kind: "unavailable", reason: Some(shortage(&msg).unwrap_or(reason)), msg }
    }
    /// The load couldn't start, for a cause that has no `Reason`.
    pub fn could_not_start(msg: impl Into<String>) -> Fatal {
        Fatal::unavailable(Reason::CouldNotStart, msg)
    }
    /// CUDA couldn't open the card.
    pub fn no_cuda(msg: impl Into<String>) -> Fatal {
        let msg = msg.into();
        Fatal::unavailable(if cuda::means_no_card(&msg) { Reason::NoCard } else { Reason::CouldNotStart }, msg)
    }
    /// CUDA didn't take the compiled GPU code, on a card that it isn't compiled for or for another cause. Only an
    /// error about the code itself means that this card can't run it. CUDA can also say that the driver is too old.
    fn no_code(card: &str, e: &str) -> Fatal {
        if e.contains("CUDA_ERROR_CALL_REQUIRES_NEWER_DRIVER") {
            Fatal::unavailable(Reason::DriverTooOld, format!("the driver is too old for the GPU code, on {card} ({e})"))
        } else if code_refused(e) {
            Fatal::unavailable(Reason::CardNotSupported, format!("{card} isn't supported: this version runs on RTX 30, 40 and 50 cards ({e})"))
        } else {
            Fatal::could_not_start(format!("{card} ({e})"))
        }
    }
    /// CUDA didn't take the compiled GPU code, on a card of this compute capability. A card that the code is compiled
    /// for can run it. If the driver refuses the code there, the driver is older than the code.
    pub fn no_code_for(card: &str, capability: (i32, i32), e: &str) -> Fatal {
        let e = format!("compute capability {}.{}; {e}", capability.0, capability.1);
        if COMPILED_FOR.contains(&capability) && code_refused(&e) {
            Fatal::unavailable(Reason::DriverTooOld, format!("the driver doesn't take the GPU code, which is compiled for {card} ({e})"))
        } else {
            Fatal::no_code(card, &e)
        }
    }
    /// The first work that a load gives the card failed. If the driver refused it, the card can't do that work and
    /// the load can't run. Any other failure happened while the card was working, and is an error of the card.
    pub fn first_work(msg: impl Into<String>) -> Fatal {
        let msg = msg.into();
        let refused = ["CUDA_ERROR_INVALID_VALUE", "CUDA_ERROR_LAUNCH_OUT_OF_RESOURCES", "CUDA_ERROR_NOT_SUPPORTED", "CUDA_ERROR_NOT_PERMITTED"].iter().any(|name| msg.contains(name));
        if refused { Fatal::could_not_start(msg) } else { Fatal::driver(msg) }
    }
    /// Vulkan failed with `e` while the load was being set up. The error's name goes into the message, where
    /// `shortage` looks for it. A lost card is an error of the card. With anything else the load can't run.
    pub fn vulkan_set_up(doing: impl std::fmt::Display, e: ash::vk::Result) -> Fatal {
        let msg = format!("{doing} ({e:?})");
        if e == ash::vk::Result::ERROR_DEVICE_LOST { Fatal::driver(msg) } else { Fatal::could_not_start(msg) }
    }
    /// The driver refused or failed GPU work. If memory or encoder sessions ran out, the load can't run: other
    /// programs use those too, so that isn't an error of the card.
    pub fn driver(msg: impl Into<String>) -> Fatal {
        let msg = msg.into();
        match shortage(&msg) {
            Some(reason) => Fatal::unavailable(reason, msg),
            None => Fatal { kind: "driver_error", reason: None, msg },
        }
    }
    pub fn unreproducible(msg: impl Into<String>) -> Fatal {
        Fatal { kind: "unreproducible", reason: Some(Reason::NotRepeatable), msg: msg.into() }
    }
}

/// The compute capabilities that the GPU code is compiled for: those of the RTX 30, 40 and 50 cards (`gpu/build.sh`).
const COMPILED_FOR: [(i32, i32); 3] = [(8, 6), (8, 9), (12, 0)];

/// Whether CUDA's answer to loading compiled GPU code is about the code itself: no part of it is for the card, or the
/// driver can't read it.
fn code_refused(e: &str) -> bool {
    ["CUDA_ERROR_NO_BINARY_FOR_GPU", "CUDA_ERROR_INVALID_IMAGE", "CUDA_ERROR_UNSUPPORTED_PTX_VERSION", "CUDA_ERROR_INSUFFICIENT_LOADER_VERSION"].iter().any(|name| e.contains(name))
}

/// The message for when every session that the encoder allows is in use, by this or another program. Older drivers
/// answer "out of memory" instead.
pub const NO_SESSION_LEFT: &str = "no session left";

/// The reason for a driver message that names a shortage: an out-of-memory error of CUDA, the encoder or Vulkan, or
/// no encoder session left. Memory can be free when every session is taken, so that one isn't called a shortage of
/// memory.
fn shortage(message: &str) -> Option<Reason> {
    if message.contains(NO_SESSION_LEFT) {
        return Some(Reason::CouldNotStart);
    }
    ["CUDA_ERROR_OUT_OF_MEMORY", "NV_ENC_ERR_OUT_OF_MEMORY", "ERROR_OUT_OF_DEVICE_MEMORY", "ERROR_OUT_OF_HOST_MEMORY"].iter().any(|name| message.contains(name)).then_some(Reason::OutOfMemory)
}

/// True once the engine has asked this load to stop.
pub fn stop_requested() -> bool {
    STOP.load(Ordering::Relaxed)
}

/// Prints one message for the engine.
pub fn emit(message: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{message}");
    let _ = out.flush();
}

/// Sends a message that must be on disk before the load goes on, and waits for the engine's answer. Returns false if
/// none came within a few seconds. The load goes on either way.
pub fn announce(message: Value) -> bool {
    let before = ANSWERS.load(Ordering::Relaxed);
    emit(message);
    let start = Instant::now();
    while ANSWERS.load(Ordering::Relaxed) == before {
        if stop_requested() || start.elapsed() > Duration::from_secs(5) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    true
}

/// With `STRESS_INJECT=xbar` (or `sys`, `video`, `core`) that load damages its own data or reference once, to show
/// that its check and the engine's handling of an error work.
pub fn inject_fault(load: &str) -> bool {
    crate::variables::INJECT.get().is_some_and(|named| named == load)
}

/// The hash that all test data is made from.
pub fn hash(i: u32) -> u32 {
    let mut i = i.wrapping_mul(2654435761);
    i ^= i >> 15;
    i = i.wrapping_mul(0x85ebca6b);
    i ^ (i >> 13)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_out_of_memory_is_not_a_driver_error() {
        for message in ["cuMemAlloc: CUDA_ERROR_OUT_OF_MEMORY (2)", "hevc: the encoder reported NV_ENC_ERR_OUT_OF_MEMORY (open session)", "Vulkan error during texture: ERROR_OUT_OF_DEVICE_MEMORY"] {
            let fatal = Fatal::driver(message);
            assert_eq!((fatal.kind, fatal.reason), ("unavailable", Some(Reason::OutOfMemory)), "{message}");
            // A shortage of memory is the reason even if the load gives another.
            assert_eq!(Fatal::could_not_start(message).reason, Some(Reason::OutOfMemory), "{message}");
        }
        // Every encoder session taken is a shortage too, of sessions: memory can be free.
        let no_session = format!("hevc: the encoder reported error 21: {NO_SESSION_LEFT} (open session)");
        let fatal = Fatal::driver(&no_session);
        assert_eq!((fatal.kind, fatal.reason), ("unavailable", Some(Reason::CouldNotStart)));
        assert_eq!(Fatal::unavailable(Reason::NotAnswering, &no_session).reason, Some(Reason::CouldNotStart));
        for message in ["starting GPU code 'hunt': CUDA_ERROR_LAUNCH_OUT_OF_RESOURCES (701)", "hevc: the encoder reported error 8 (encode)", "Vulkan error during texture: ERROR_DEVICE_LOST"] {
            let fatal = Fatal::driver(message);
            assert_eq!((fatal.kind, fatal.reason), ("driver_error", None), "{message}");
            assert_eq!(Fatal::could_not_start(message).reason, Some(Reason::CouldNotStart), "{message}");
        }
    }

    #[test]
    fn what_vulkan_says_during_set_up_is_known_for_what_it_is() {
        use ash::vk::Result as Vk;
        for shortage in [Vk::ERROR_OUT_OF_DEVICE_MEMORY, Vk::ERROR_OUT_OF_HOST_MEMORY] {
            assert_eq!(Fatal::vulkan_set_up("couldn't set up a job", shortage).reason, Some(Reason::OutOfMemory), "{shortage:?}");
        }
        assert_eq!(Fatal::vulkan_set_up("couldn't set up a job", Vk::ERROR_DEVICE_LOST).kind, "driver_error");
        assert_eq!(Fatal::vulkan_set_up("couldn't open the card", Vk::ERROR_FEATURE_NOT_PRESENT).reason, Some(Reason::CouldNotStart));
    }

    /// Asks for a list of three entries as a load does. Vulkan gives `number` to the question for how many there are,
    /// and `lists` in turn to the questions for the list, with as many of the entries as there is room for. Returns
    /// what the load gets, and how many times the list was asked for.
    fn list_from(number: ash::vk::Result, lists: &[ash::vk::Result]) -> (Result<Vec<u32>, NoList>, usize) {
        let entries = [7u32, 8, 9];
        let mut asked = 0;
        let got = vulkan_list(|count: &mut u32, room: *mut u32| {
            if room.is_null() {
                *count = entries.len() as u32;
                return number;
            }
            assert!(asked < lists.len(), "the list is asked for again after {asked} times");
            *count = (*count).min(entries.len() as u32);
            unsafe { std::ptr::copy_nonoverlapping(entries.as_ptr(), room, *count as usize) };
            asked += 1;
            lists[asked - 1]
        });
        (got, asked)
    }

    #[test]
    fn a_list_that_stays_incomplete_is_asked_for_a_few_times_and_no_more() {
        use ash::vk::Result as Vk;
        const INCOMPLETE: Vk = Vk::INCOMPLETE;
        let whole = || -> Result<Vec<u32>, NoList> { Ok(vec![7, 8, 9]) };
        assert_eq!(list_from(Vk::SUCCESS, &[Vk::SUCCESS]), (whole(), 1));
        // Incomplete once, and four times: it is asked for again, and the whole list is taken.
        assert_eq!(list_from(Vk::SUCCESS, &[INCOMPLETE, Vk::SUCCESS]), (whole(), 2));
        assert_eq!(list_from(Vk::SUCCESS, &[INCOMPLETE, INCOMPLETE, INCOMPLETE, INCOMPLETE, Vk::SUCCESS]), (whole(), 5));
        // Incomplete every time: five questions, and no sixth.
        let (got, asked) = list_from(Vk::SUCCESS, &[INCOMPLETE; LIST_TRIES]);
        assert_eq!((&got, asked), (&Err(NoList { answer: INCOMPLETE, at_every_try: true }), 5));
        assert_eq!(got.unwrap_err().to_string(), "INCOMPLETE, 5 times in a row");
        // An error ends the asking: at the list, also after an incomplete one, and at the question for the number.
        for failing in [&[Vk::ERROR_OUT_OF_HOST_MEMORY][..], &[INCOMPLETE, INCOMPLETE, Vk::ERROR_DEVICE_LOST][..]] {
            let failed = Err(NoList { answer: *failing.last().unwrap(), at_every_try: false });
            assert_eq!(list_from(Vk::SUCCESS, failing), (failed, failing.len()));
        }
        for number in [Vk::ERROR_INITIALIZATION_FAILED, INCOMPLETE] {
            let (got, asked) = list_from(number, &[]);
            assert_eq!((&got, asked), (&Err(NoList { answer: number, at_every_try: false }), 0));
            assert_eq!(got.unwrap_err().to_string(), format!("{number:?}"));
        }
    }

    #[test]
    fn a_list_that_became_shorter_has_the_entries_that_vulkan_gave() {
        let got = vulkan_list(|count: &mut u32, room: *mut u32| {
            if room.is_null() {
                *count = 3;
            } else {
                unsafe { room.write(7) };
                *count = 1;
            }
            ash::vk::Result::SUCCESS
        });
        assert_eq!(got, Ok(vec![7]));
    }

    #[test]
    fn cuda_failing_at_a_loads_start_is_told_by_what_failed() {
        for (message, reason) in [("couldn't load libcuda.so.1: no such file", Reason::NoCard), ("cuInit: CUDA_ERROR_NO_DEVICE (100)", Reason::NoCard), ("cuDevicePrimaryCtxRetain: CUDA_ERROR_OUT_OF_MEMORY (2)", Reason::OutOfMemory), ("cuInit: CUDA_ERROR_UNKNOWN (999)", Reason::CouldNotStart)] {
            assert_eq!(Fatal::no_cuda(message).reason, Some(reason), "{message}");
        }
        assert_eq!(Fatal::no_code("A card", "cuModuleLoadData: CUDA_ERROR_NO_BINARY_FOR_GPU (209)").reason, Some(Reason::CardNotSupported));
        assert_eq!(Fatal::no_code("A card", "cuModuleLoadData: CUDA_ERROR_OUT_OF_MEMORY (2)").reason, Some(Reason::OutOfMemory));
        // Code that is refused on a card that it is compiled for: the driver is older than the code.
        let refused = "cuModuleLoadData: CUDA_ERROR_INSUFFICIENT_LOADER_VERSION (227)";
        for capability in [(8, 6), (8, 9), (12, 0)] {
            assert_eq!(Fatal::no_code_for("A card", capability, refused).reason, Some(Reason::DriverTooOld), "{capability:?}");
        }
        for capability in [(7, 5), (8, 0), (8, 7), (12, 1), (0, 0)] {
            assert_eq!(Fatal::no_code_for("A card", capability, refused).reason, Some(Reason::CardNotSupported), "{capability:?}");
        }
        assert_eq!(Fatal::no_code_for("A card", (12, 0), "cuModuleLoadData: CUDA_ERROR_OUT_OF_MEMORY (2)").reason, Some(Reason::OutOfMemory));
        assert_eq!(Fatal::no_code_for("A card", (12, 0), "cuModuleLoadData: CUDA_ERROR_INVALID_SOURCE (300)").reason, Some(Reason::CouldNotStart));
        // CUDA's own word for a driver that is too old, on any card. A mismatch of the driver's parts isn't that.
        for capability in [(12, 0), (7, 5)] {
            assert_eq!(Fatal::no_code_for("A card", capability, "cuModuleLoadData: CUDA_ERROR_CALL_REQUIRES_NEWER_DRIVER (36)").reason, Some(Reason::DriverTooOld), "{capability:?}");
        }
        assert_eq!(Fatal::no_code_for("A card", (12, 0), "cuModuleLoadData: CUDA_ERROR_SYSTEM_DRIVER_MISMATCH (803)").reason, Some(Reason::CouldNotStart));
        // The first kernel: refused because the card can't run it, short of memory, or failed while running.
        assert_eq!(Fatal::first_work("starting GPU code 'hunt': CUDA_ERROR_INVALID_VALUE (1)").reason, Some(Reason::CouldNotStart));
        assert_eq!(Fatal::first_work("cuMemsetD8: CUDA_ERROR_OUT_OF_MEMORY (2)").reason, Some(Reason::OutOfMemory));
        for message in ["cuCtxSynchronize: CUDA_ERROR_LAUNCH_FAILED (719)", "cuCtxSynchronize: CUDA_ERROR_ILLEGAL_ADDRESS (700)", "cuMemcpyDtoH: CUDA_ERROR_UNKNOWN (999)"] {
            assert_eq!(Fatal::first_work(message).kind, "driver_error", "{message}");
        }
    }
}

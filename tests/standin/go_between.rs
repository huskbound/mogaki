//! A go-between for Vulkan, for the tests of the Core load. It is built as `libvulkan.so.1`, so the program loads it
//! in place of Vulkan's loader. It passes every call on to the real loader, and so to the software driver, and holds
//! back what `STANDIN` asks for. `common::go_between` builds it.
//!
//! The Core load hands every frame to the card as four pieces of work: the first run of the frame's job, its first
//! drawing, the job's second run, and the second drawing. Frames are counted here from the end of the sizing, which
//! the load ends by reading the times of the passes. The first one after that is frame 0. With
//! `STRESS_CORE_PICTURE` the first eight are the frames drawn for the picture.
//!
//! In `STANDIN`, a comma-separated list, with `n` such a frame's number:
//!
//! - `slow-start=s`: the first frame that the load draws to size itself is answered as done only `s` seconds after
//!   it was first asked for.
//! - `undrawn@n`: the second drawing of frame n isn't done, but is reported as done.
//! - `no-job@n`: the first run of frame n's job isn't done, but is reported as done.
//! - `stuck@n`: the card never answers that the second drawing of frame n is done.
//! - `late=s@n`: it answers so only `s` seconds after it was first asked.
//! - `lost@n`: the card is lost during frame n. From that frame's second drawing on no work is done. The wait for
//!   that drawing is answered with "lost", and so is every wait and every piece of work after it.
//! - `lost-unsaid@n`: the same, but the wait for that drawing is still answered with "done".
//! - `lost-work=n`: the card is lost at the n-th work after the sizing that isn't a piece of a frame, counted from
//!   0. Such works are the copy of the picture and the fill of the hash grid when a segment starts.
//! - `short-work=n`: the n-th such work is refused with "out of memory". The card is still there.
//!
//! When the two drawings of a frame differ, the load asks whether the card is still there, with a hand-over that has
//! no work in it. Those questions are counted from 0 as well:
//!
//! - `short-answer=n`: the n-th question is answered with "out of memory". The card is still there.
//! - `no-answer=n`: the n-th question is never answered.
//!
//! And of the card itself:
//!
//! - `groups=n`: the card says that a dispatch can have `n` work groups in its first direction.
#![allow(non_snake_case, clippy::missing_safety_doc)]

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// A function of Vulkan whose arguments aren't known here.
type Function = unsafe extern "C" fn();
/// `vkGetInstanceProcAddr` and `vkGetDeviceProcAddr`.
type Lookup = unsafe extern "C" fn(*mut c_void, *const c_char) -> Option<Function>;
type Begin = unsafe extern "C" fn(*mut c_void, *const BeginInfo) -> i32;
type Submit = unsafe extern "C" fn(*mut c_void, u32, *const SubmitInfo, u64) -> i32;
type Wait = unsafe extern "C" fn(*mut c_void, u32, *const u64, u32, u64) -> i32;
type Results = unsafe extern "C" fn(*mut c_void, u64, u32, u32, usize, *mut c_void, u64, u32) -> i32;
type Properties = unsafe extern "C" fn(*mut c_void, *mut u8);

/// Vulkan's answers: `VK_TIMEOUT`, `VK_ERROR_DEVICE_LOST` and `VK_ERROR_OUT_OF_DEVICE_MEMORY`.
const TIMEOUT: i32 = 2;
const LOST: i32 = -4;
const SHORT: i32 = -2;
/// `VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT`, which the load sets for the pieces of a frame and for nothing else.
const ONE_TIME: u32 = 1;
/// The second drawing among a frame's four pieces, and the first run of its job.
const SECOND_DRAWING: u64 = 3;
const FIRST_JOB: u64 = 0;
/// Where `maxComputeWorkGroupCount` starts in `VkPhysicalDeviceProperties`, in bytes: three numbers of four bytes.
const GROUPS_AT: usize = 516;

#[repr(C)]
struct BeginInfo {
    kind: i32,
    next: *const c_void,
    flags: u32,
    inheritance: *const c_void,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct SubmitInfo {
    kind: i32,
    next: *const c_void,
    waits: u32,
    wait_for: *const u64,
    stages: *const u32,
    lists: u32,
    list: *const *mut c_void,
    signals: u32,
    signal: *const u64,
}

extern "C" {
    fn dlopen(file: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
}

// ---- what goes wrong ----

struct Entry {
    what: String,
    number: Option<f64>,
    frame: Option<u64>,
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    /// The real functions.
    properties: Option<Properties>,
    device_lookup: Option<Lookup>,
    begin: Option<Begin>,
    submit: Option<Submit>,
    wait: Option<Wait>,
    results: Option<Results>,
    /// The lists of commands that are pieces of a frame.
    pieces: Vec<*mut c_void>,
    /// How many pieces of frames were handed over, and how many of them when the sizing ended.
    handed_over: u64,
    sized_at: Option<u64>,
    /// How many other works were handed over since the sizing.
    others: u64,
    /// How many times the load asked whether the card is still there, and the fence of the question that `no-answer`
    /// names.
    questions: u64,
    unanswered: Option<u64>,
    /// The fence of the second drawing that `stuck`, `late`, `lost` or `lost-unsaid` names, and when it was first
    /// waited for.
    held: Option<u64>,
    asked_since: Option<Instant>,
    /// When a frame of the sizing was first waited for.
    sizing_since: Option<Instant>,
    /// The card is lost.
    gone: bool,
}

// The handles are only compared, never used.
unsafe impl Send for State {}

impl State {
    fn entry(&self, what: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.what == what)
    }
    /// The frame that this entry names.
    fn at(&self, what: &str) -> Option<u64> {
        self.entry(what)?.frame
    }
}

fn state() -> MutexGuard<'static, State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| {
        let text = std::env::var("STANDIN").unwrap_or_default();
        let entries = text.split(',').map(str::trim).filter(|entry| !entry.is_empty()).map(|entry| {
            let (what, frame) = entry.split_once('@').map_or((entry, None), |(what, frame)| (what, frame.parse().ok()));
            let (what, number) = what.split_once('=').map_or((what, None), |(what, number)| (what, number.parse().ok()));
            Entry { what: what.to_string(), number, frame }
        }).collect();
        Mutex::new(State { entries, ..State::default() })
    }).lock().unwrap()
}

// ---- the calls that are looked at ----

/// What the card says of itself.
unsafe extern "C" fn properties(card: *mut c_void, of_it: *mut u8) {
    let state = state();
    let (real, groups) = (state.properties.unwrap(), state.entry("groups").and_then(|entry| entry.number));
    drop(state);
    real(card, of_it);
    if let Some(groups) = groups {
        let place = of_it.add(GROUPS_AT) as *mut u32;
        // Vulkan asks every card for 65,535 or more in each direction. Other numbers mean that this isn't the place.
        if (0..3).all(|direction| place.add(direction).read_unaligned() >= 65_535) {
            place.write_unaligned(groups as u32);
        } else {
            eprintln!("The go-between didn't find the card's work groups.");
        }
    }
}

unsafe extern "C" fn begin(list: *mut c_void, info: *const BeginInfo) -> i32 {
    let mut state = state();
    state.pieces.retain(|piece| *piece != list);
    if (*info).flags & ONE_TIME != 0 {
        state.pieces.push(list);
    }
    let real = state.begin.unwrap();
    drop(state);
    real(list, info)
}

/// The end of the sizing.
unsafe extern "C" fn results(device: *mut c_void, pool: u64, first: u32, count: u32, size: usize, data: *mut c_void, stride: u64, flags: u32) -> i32 {
    let mut state = state();
    state.sized_at = Some(state.handed_over);
    let real = state.results.unwrap();
    drop(state);
    real(device, pool, first, count, size, data, stride, flags)
}

unsafe extern "C" fn submit(queue: *mut c_void, count: u32, submits: *const SubmitInfo, fence: u64) -> i32 {
    let mut state = state();
    if state.gone {
        return LOST;
    }
    let real = state.submit.unwrap();
    if count == 0 {
        let nth = state.questions;
        state.questions += 1;
        let is = |what: &str| state.entry(what).is_some_and(|entry| entry.number == Some(nth as f64));
        let (short, unanswered) = (is("short-answer"), is("no-answer"));
        if short {
            return SHORT;
        }
        if unanswered {
            state.unanswered = Some(fence);
        }
    }
    let is_piece = count == 1 && (*submits).lists == 1 && state.pieces.contains(&*(*submits).list);
    let mut undone = false;
    if is_piece {
        let nth = state.handed_over;
        state.handed_over += 1;
        if let Some(since) = state.sized_at.and_then(|sized_at| nth.checked_sub(sized_at)) {
            let (frame, piece) = (since / 4, since % 4);
            let is = |what: &str, which: u64| state.at(what) == Some(frame) && piece == which;
            let from = |what: &str| state.at(what).is_some_and(|at| frame > at || (frame == at && piece == SECOND_DRAWING));
            undone = is("undrawn", SECOND_DRAWING) || is("no-job", FIRST_JOB) || from("lost") || from("lost-unsaid");
            if ["stuck", "late", "lost", "lost-unsaid"].iter().any(|what| is(what, SECOND_DRAWING)) {
                state.held = Some(fence);
            }
        }
    } else if state.sized_at.is_some() && count == 1 {
        let nth = state.others;
        state.others += 1;
        let is = |what: &str| state.entry(what).is_some_and(|entry| entry.number == Some(nth as f64));
        let (lost, short) = (is("lost-work"), is("short-work"));
        if lost {
            state.gone = true;
            return LOST;
        }
        if short {
            return SHORT;
        }
    }
    drop(state);
    if undone {
        // The same hand-over without its commands, so that the fence still says "done".
        let nothing = SubmitInfo { lists: 0, list: std::ptr::null(), ..*submits };
        return real(queue, 1, &nothing, fence);
    }
    real(queue, count, submits, fence)
}

unsafe extern "C" fn wait(device: *mut c_void, count: u32, fences: *const u64, all: u32, nanoseconds: u64) -> i32 {
    let mut state = state();
    if state.gone {
        return LOST;
    }
    let real = state.wait.unwrap();
    let waited_for = std::slice::from_raw_parts(fences, count as usize);
    // A frame is waited for with the four fences of its pieces.
    let slow_start = state.entry("slow-start").and_then(|entry| entry.number).filter(|_| state.sized_at.is_none() && count == 4);
    let too_soon = slow_start.is_some_and(|secs| state.sizing_since.get_or_insert_with(Instant::now).elapsed().as_secs_f64() < secs);
    if too_soon || state.unanswered.is_some_and(|fence| waited_for.contains(&fence)) {
        drop(state);
        std::thread::sleep(Duration::from_nanos(nanoseconds));
        return TIMEOUT;
    }
    if state.held.is_some_and(|held| waited_for.contains(&held)) {
        if state.entry("lost").is_some() {
            state.gone = true;
            return LOST;
        }
        if state.entry("lost-unsaid").is_some() {
            drop(state);
            let answer = real(device, count, fences, all, nanoseconds);
            if answer == 0 {
                self::state().gone = true;
            }
            return answer;
        }
        let asked_for = state.asked_since.get_or_insert_with(Instant::now).elapsed().as_secs_f64();
        let answers_after = state.entry("late").and_then(|late| late.number);
        if answers_after.is_none_or(|secs| asked_for < secs) {
            drop(state);
            std::thread::sleep(Duration::from_nanos(nanoseconds));
            return TIMEOUT;
        }
    }
    drop(state);
    real(device, count, fences, all, nanoseconds)
}

// ---- passing on ----

/// The real `vkGetInstanceProcAddr`. The loader is opened by its full path: its name alone would find this library.
fn loader() -> Option<Lookup> {
    static LOADER: OnceLock<Option<Lookup>> = OnceLock::new();
    *LOADER.get_or_init(|| unsafe {
        for folder in [format!("/usr/lib/{}-linux-gnu", std::env::consts::ARCH), "/usr/lib64".to_string(), "/usr/lib".to_string()] {
            let path = CString::new(format!("{folder}/libvulkan.so.1")).unwrap();
            let library = dlopen(path.as_ptr(), 2);
            if !library.is_null() {
                let lookup = dlsym(library, c"vkGetInstanceProcAddr".as_ptr());
                return (!lookup.is_null()).then(|| std::mem::transmute::<*mut c_void, Lookup>(lookup));
            }
        }
        eprintln!("The go-between found no libvulkan.so.1 to pass the calls on to.");
        None
    })
}

unsafe extern "C" fn device_function(device: *mut c_void, name: *const c_char) -> Option<Function> {
    let mut state = state();
    let real = (state.device_lookup?)(device, name)?;
    Some(match CStr::from_ptr(name).to_bytes() {
        b"vkBeginCommandBuffer" => {
            state.begin = Some(std::mem::transmute::<Function, Begin>(real));
            std::mem::transmute::<Begin, Function>(begin)
        }
        b"vkQueueSubmit" => {
            state.submit = Some(std::mem::transmute::<Function, Submit>(real));
            std::mem::transmute::<Submit, Function>(submit)
        }
        b"vkWaitForFences" => {
            state.wait = Some(std::mem::transmute::<Function, Wait>(real));
            std::mem::transmute::<Wait, Function>(wait)
        }
        b"vkGetQueryPoolResults" => {
            state.results = Some(std::mem::transmute::<Function, Results>(real));
            std::mem::transmute::<Results, Function>(results)
        }
        _ => real,
    })
}

#[no_mangle]
pub unsafe extern "C" fn vkGetInstanceProcAddr(instance: *mut c_void, name: *const c_char) -> Option<Function> {
    let real = (loader()?)(instance, name)?;
    Some(match CStr::from_ptr(name).to_bytes() {
        b"vkGetDeviceProcAddr" => {
            state().device_lookup = Some(std::mem::transmute::<Function, Lookup>(real));
            std::mem::transmute::<Lookup, Function>(device_function)
        }
        b"vkGetPhysicalDeviceProperties" => {
            state().properties = Some(std::mem::transmute::<Function, Properties>(real));
            std::mem::transmute::<Properties, Function>(properties)
        }
        _ => real,
    })
}

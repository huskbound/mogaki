//! A stand-in for the four libraries of NVIDIA's driver that the program loads (CUDA, the video encoder, the video
//! decoder and the sensors) and for Vulkan (`vulkan.rs`), all in one file. It uses no graphics card.
//! `common::standin` builds it.
//!
//! An encoded frame is a few bytes made from its format, pass and number, and a decoded picture is a number made from
//! the encoded frame. So the output is correct and repeatable, unless `STANDIN` says otherwise: a comma-separated
//! list of what goes wrong, each `<what>@<when>`, `<what>=<answer>@<when>` or `<what>=<number>`. `when` is in seconds
//! from the first call that this list can change, such as the start of the first video session. Each entry happens
//! once, to the first call after that time. `ref:` before an entry limits it to the recording of the video
//! references, and `run:` to the test itself.
//!
//! Encoder: `wrong-frame@s`, `encode-answers=n@s`, `encode-hangs@s`, `busy@s` (try again later), `open-answers=n@s`,
//! `open-hangs@s`, `open-ms=n` (how long opening a session takes), `preset-answers=n@s` and `init-answers=n@s` (the
//! two steps that give a session its settings once it is open), `sessions=n` (how many can be open at once),
//! `beyond-answers=n` (the answer to one more),
//! `session-wrong=n` (the n-th session gives a wrong frame), `frame-ms=n` (how long a frame takes), `close-hangs`
//! (closing a session that answered with an error never returns).
//!
//! Decoder: `wrong-picture@s`, `decode-answers=n@s`, `decoder-answers=n@s` (when it is created), `parser-answers=n`
//! (what the parser returns after a callback reported a failure), `pass-wrong=n` (a wrong picture in the n-th pass
//! through the frames), `close-hangs` (closing a parser never returns after a callback reported a failure).
//!
//! The XBAR kernel (`hunt`), with `s` from the start of the load: `wrong-read@s` and `wrong-write@s` (one wrong
//! transfer), `lost-write@s` (one that never arrives), `same-number@s` (in one launch two blocks run on one shader
//! unit: both hand back its number, and one reads back what the other wrote), `same-numbers@s` (the same in every
//! launch from then on), `launch-answers=n@s`,
//! `alloc-answers=n@s` (for memory on the card), `left-out-numbers=n` (the last shader units are numbered this much
//! higher), `cache-mib=n`. It isn't the kernel of `gpu/xbar.cu`, and does less: in each launch it compares all of the
//! buffer that is read with the right data, and every group of threads writes one chunk and reads it back at once.
//! So it also finds damage in the card's memory that isn't in the list, and a write outside the buffer ends the
//! load.
//!
//! CUDA: `module-answers=n` (its answer when compiled GPU code is loaded), `capability=n` (the card's compute
//! capability times ten, 75 for 7.5; 12.0 without it), `write-answers=n@s` (its answer when the program writes into
//! the card's memory, which the XBAR load does to cut the kernel's log back).
//!
//! Sensors, with `s` from the first reading: `sensors-fail@s` (every reading from then on), `sensors-hang@s`,
//! `sensors-move` (every reading rises for half a second and then falls, instead of staying the same),
//! `sensors-slow=n` (the temperature takes n ms to read, each time), `sensors-open=n` (opening them takes n ms),
//! `name-answers=n` (the answer to the call for the card's name).
#![allow(non_snake_case, clippy::missing_safety_doc)]

#[path = "../../src/nv/video_sys.rs"]
mod video_sys;
mod vulkan;

use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use video_sys as vs;

// ---- what goes wrong ----

struct Entry {
    what: String,
    answer: Option<u32>,
    at: f64,
    done: AtomicBool,
}

struct Script {
    start: OnceLock<Instant>,
    recording: bool,
    entries: Vec<Entry>,
}

fn script() -> &'static Script {
    static SCRIPT: OnceLock<Script> = OnceLock::new();
    SCRIPT.get_or_init(|| {
        let recording = std::env::args().any(|arg| arg == "video-ref");
        let text = std::env::var("STANDIN").unwrap_or_default();
        let entries = text.split(',').map(str::trim).filter(|entry| !entry.is_empty()).filter_map(|entry| {
            let entry = match entry.split_once(':') {
                Some(("ref", rest)) if recording => rest,
                Some(("run", rest)) if !recording => rest,
                Some(_) => return None,
                None => entry,
            };
            let (what, at) = entry.split_once('@').map_or((entry, 0.0), |(what, at)| (what, at.parse().expect("a time")));
            let (what, answer) = what.split_once('=').map_or((what, None), |(what, answer)| (what, Some(answer.parse().expect("a number"))));
            Some(Entry { what: what.to_string(), answer, at, done: AtomicBool::new(false) })
        }).collect();
        Script { start: OnceLock::new(), recording, entries }
    })
}

/// Whether this happens now. Returns its answer, or 0 if the entry has none.
fn happens(what: &str) -> Option<u32> {
    let now = script().start.get_or_init(Instant::now).elapsed().as_secs_f64();
    let entry = script().entries.iter().find(|e| e.what == what && now >= e.at && !e.done.swap(true, SeqCst))?;
    eprintln!("stand-in at {now:.2} s: {what}");
    Some(entry.answer.unwrap_or(0))
}

/// Whether this has begun. It stays true from then on.
fn began(what: &str) -> bool {
    let now = script().start.get_or_init(Instant::now).elapsed().as_secs_f64();
    script().entries.iter().any(|e| e.what == what && now >= e.at)
}

/// The number that is set for this name.
fn setting(what: &str) -> Option<u32> {
    script().entries.iter().find(|e| e.what == what)?.answer
}

/// Whether the list has this entry with this number.
fn listed(what: &str, number: u32) -> bool {
    script().entries.iter().any(|e| e.what == what && e.answer == Some(number))
}

fn hang() -> ! {
    loop {
        std::thread::sleep(Duration::from_secs(1000));
    }
}

fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3))
}

/// For something that does one piece after the other: when it will have finished the next one.
fn finished(free_at: &mut Instant, takes: Duration) -> Instant {
    *free_at = (*free_at).max(Instant::now()) + takes;
    *free_at
}

fn sleep_until(when: Instant) {
    std::thread::sleep(when.saturating_duration_since(Instant::now()));
}

unsafe fn text(out: *mut c_char, room: usize, text: &CStr) {
    let bytes = text.to_bytes_with_nul();
    assert!(bytes.len() <= room);
    std::ptr::copy_nonoverlapping(bytes.as_ptr() as *const c_char, out, bytes.len());
}

// ---- CUDA: the card's memory is the PC's ----

const GEN: usize = 1;
const HASHF: usize = 2;
const FILL: usize = 3;
const HUNT: usize = 4;
const SHADER_UNITS: u32 = 84;

#[no_mangle]
pub extern "C" fn cuInit(_: u32) -> i32 {
    script();
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuDeviceGet(device: *mut i32, _: i32) -> i32 {
    *device = 0;
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuDeviceGetName(out: *mut c_char, room: i32, _: i32) -> i32 {
    text(out, room as usize, c"Stand-in card");
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuDeviceGetAttribute(value: *mut i32, attribute: i32, _: i32) -> i32 {
    *value = match attribute {
        16 => SHADER_UNITS as i32,
        38 => (setting("cache-mib").unwrap_or(64) << 20) as i32,
        // The compute capability: 12.0.
        75 => setting("capability").unwrap_or(120) as i32 / 10,
        76 => setting("capability").unwrap_or(120) as i32 % 10,
        _ => 1,
    };
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuDevicePrimaryCtxRetain(ctx: *mut *mut c_void, _: i32) -> i32 {
    *ctx = 0x1000 as *mut c_void;
    0
}
#[no_mangle]
pub extern "C" fn cuCtxSetCurrent(_: *mut c_void) -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn cuCtxSynchronize() -> i32 {
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuModuleLoadData(module: *mut *mut c_void, _: *const c_void) -> i32 {
    if let Some(answer) = setting("module-answers") {
        return answer as i32;
    }
    *module = 1 as *mut c_void;
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuModuleGetFunction(function: *mut *mut c_void, _: *mut c_void, name: *const c_char) -> i32 {
    *function = match CStr::from_ptr(name).to_str() {
        Ok("gen") => GEN,
        Ok("hashf") => HASHF,
        Ok("fill") => FILL,
        Ok("hunt") => HUNT,
        _ => return 500, // CUDA_ERROR_NOT_FOUND
    } as *mut c_void;
    0
}
#[no_mangle]
pub extern "C" fn cuFuncSetAttribute(_: *mut c_void, _: i32, _: i32) -> i32 {
    0
}

/// Memory with its size stored in front of it.
unsafe fn take(bytes: usize) -> u64 {
    let layout = std::alloc::Layout::from_size_align(bytes + 64, 64).unwrap();
    let p = std::alloc::alloc_zeroed(layout);
    *(p as *mut usize) = bytes;
    p as u64 + 64
}
unsafe fn give_back(p: u64) {
    let p = (p - 64) as *mut u8;
    std::alloc::dealloc(p, std::alloc::Layout::from_size_align(*(p as *mut usize) + 64, 64).unwrap());
}

#[no_mangle]
pub unsafe extern "C" fn cuMemAlloc_v2(p: *mut u64, bytes: usize) -> i32 {
    if let Some(answer) = happens("alloc-answers") {
        return answer as i32;
    }
    *p = take(bytes);
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuMemAllocPitch_v2(p: *mut u64, pitch: *mut usize, width: usize, rows: usize, _: u32) -> i32 {
    *pitch = width.next_multiple_of(512);
    *p = take(*pitch * rows);
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuMemFree_v2(p: u64) -> i32 {
    give_back(p);
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuMemAllocHost_v2(p: *mut *mut c_void, bytes: usize) -> i32 {
    *p = take(bytes) as *mut c_void;
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuMemFreeHost(p: *mut c_void) -> i32 {
    give_back(p as u64);
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuMemcpyDtoH_v2(out: *mut c_void, p: u64, bytes: usize) -> i32 {
    std::ptr::copy(p as *const u8, out as *mut u8, bytes);
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuMemcpyHtoD_v2(p: u64, data: *const c_void, bytes: usize) -> i32 {
    if let Some(answer) = happens("write-answers") {
        return answer as i32;
    }
    std::ptr::copy(data as *const u8, p as *mut u8, bytes);
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuMemcpyDtoHAsync_v2(out: *mut c_void, p: u64, bytes: usize, _: *mut c_void) -> i32 {
    cuMemcpyDtoH_v2(out, p, bytes)
}
#[no_mangle]
pub unsafe extern "C" fn cuMemsetD8_v2(p: u64, value: u8, bytes: usize) -> i32 {
    std::ptr::write_bytes(p as *mut u8, value, bytes);
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuMemsetD8Async(p: u64, value: u8, bytes: usize, _: *mut c_void) -> i32 {
    cuMemsetD8_v2(p, value, bytes)
}
#[no_mangle]
pub unsafe extern "C" fn cuLaunchKernel(function: *mut c_void, blocks: u32, _: u32, _: u32, _: u32, _: u32, _: u32, _: u32, _: *mut c_void, args: *mut *mut c_void, _: *mut *mut c_void) -> i32 {
    match function as usize {
        HASHF => {
            let (picture, sum) = (*(*args as *const u64), *(*args.add(4) as *const u64));
            *(sum as *mut u64) = (*(sum as *const u64)).wrapping_add(*(picture as *const u64));
        }
        FILL => {
            let (buffer, count) = (arg::<u64>(args, 0) as *mut [u32; 4], arg::<u32>(args, 1));
            (0..count).for_each(|b| *buffer.add(b as usize) = block(b));
        }
        HUNT => return hunt(blocks, args),
        _ => {}
    }
    0
}

// ---- in place of gpu/xbar.cu, on the PC ----

/// The kernel's argument at this position.
unsafe fn arg<T: Copy>(args: *mut *mut c_void, at: usize) -> T {
    *(*args.add(at) as *const T)
}

fn mix(i: u32) -> u32 {
    let mut i = i.wrapping_mul(2654435761);
    i ^= i >> 15;
    i = i.wrapping_mul(0x85ebca6b);
    i ^ (i >> 13)
}

/// The correct data for a block of 16 bytes.
fn block(b: u32) -> [u32; 4] {
    let [x, y, z] = [1, 2, 3].map(|word| mix(b.wrapping_mul(3).wrapping_add(word)));
    [x, y, z, x ^ y ^ z ^ b]
}

/// The structures `Err` and `Out` of xbar.cu.
#[repr(C)]
struct Wrong {
    unit: u32,
    kind: u32,
    block: u32,
    got: [u32; 4],
    again: [u32; 4],
    expected: [u32; 4],
}
#[repr(C)]
struct Out {
    read: u64,
    written: u64,
    maths: u64,
    errors: u64,
    clock: u64,
    ns: u64,
    unit: u32,
    pad: u32,
}

unsafe fn hunt(units: u32, args: *mut *mut c_void) -> i32 {
    if let Some(answer) = happens("launch-answers") {
        return answer as i32;
    }
    let start = Instant::now();
    let (reads, chunks, writes, write_chunks) = (arg::<u64>(args, 0) as *const [u32; 4], arg::<u32>(args, 1), arg::<u64>(args, 2) as *mut [u32; 4], arg::<u32>(args, 3));
    let (ns, write_every, out, log, logged) = (arg::<u64>(args, 4), arg::<i32>(args, 8), arg::<u64>(args, 9) as *mut Out, arg::<u64>(args, 10) as *mut Wrong, arg::<u64>(args, 11) as *mut u32);
    let (epoch, numbered_to) = (arg::<u32>(args, 12), arg::<u32>(args, 13));
    assert!(units == SHADER_UNITS && chunks.is_power_of_two(), "{units} blocks, {chunks} chunks");
    let report = |out: &mut Out, kind: u32, b: u32, got: [u32; 4], again: [u32; 4], expected: [u32; 4]| {
        log.add(*logged as usize).write(Wrong { unit: out.unit, kind, block: b, got, again, expected });
        *logged += 1;
        out.errors += 1;
    };
    let two_on_one = write_every > 0 && (began("same-numbers") || happens("same-number").is_some());
    for nth in 0..units {
        // On a card that skips numbers, the last units have higher ones.
        let unit = if nth < units - 14 { nth } else { nth + setting("left-out-numbers").unwrap_or(0) };
        // The block that shares a shader unit has the number, and so the places, of the block before it.
        let shares = two_on_one && nth == 8;
        let unit = if shares { unit - 1 } else { unit };
        let out = &mut *out.add(nth as usize);
        (out.unit, out.ns) = (unit, ns);
        out.read = 47 * ns; // 47 bytes a nanosecond for each unit: 3,948 GB/s together
        // Each unit reads a part of the buffer. Together they read all of it.
        for chunk in (nth..chunks).step_by(units as usize) {
            for b in chunk * 32..(chunk + 1) * 32 {
                let got = *reads.add(b as usize);
                if got != block(b) {
                    report(out, 0, b, got, got, block(b));
                }
            }
        }
        if nth == 3 && write_every > 0 && happens("wrong-read").is_some() {
            let right = block(96);
            report(out, 0, 96, [right[0] ^ 1 << 7, right[1], right[2], right[3]], right, right);
        }
        if write_every == 0 {
            continue;
        }
        out.written = 4 * ns;
        // Each group of 32 threads writes to its own chunks, which follow from the unit's number.
        let (groups, wrong, lost) = (numbered_to * 32, nth == 5 && happens("wrong-write").is_some(), nth == 6 && happens("lost-write").is_some());
        // Every launch writes the data of a different block.
        let key = (epoch << 16).wrapping_mul(0x9E3779B9);
        for group in 0..32 {
            let chunk = unit * 32 + group + epoch % (write_chunks / groups) * groups;
            if chunk >= write_chunks {
                eprintln!("stand-in: shader unit {unit} writes to chunk {chunk} of {write_chunks}");
                std::process::abort();
            }
            for b in chunk * 32..(chunk + 1) * 32 {
                if !(lost && group == 0 && b == chunk * 32 + 9) {
                    *writes.add(b as usize) = block(b.wrapping_add(key));
                }
            }
            if wrong && group == 0 {
                (*writes.add(chunk as usize * 32))[2] ^= 1 << 30;
            }
            if shares && group == 0 {
                // The other block is a pass ahead and has written its next data to the same places.
                (chunk * 32..(chunk + 1) * 32).for_each(|b| *writes.add(b as usize) = block(b.wrapping_add(key).wrapping_add(0x9E3779B9)));
            }
            for b in chunk * 32..(chunk + 1) * 32 {
                let (got, right) = (*writes.add(b as usize), block(b.wrapping_add(key)));
                if got != right {
                    report(out, 1, b, got, got, right);
                }
            }
        }
    }
    sleep_until(start + Duration::from_nanos(ns));
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuStreamCreate(stream: *mut *mut c_void, _: u32) -> i32 {
    *stream = 1 as *mut c_void;
    0
}
#[no_mangle]
pub extern "C" fn cuStreamSynchronize(_: *mut c_void) -> i32 {
    0
}
#[no_mangle]
pub extern "C" fn cuStreamDestroy_v2(_: *mut c_void) -> i32 {
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuGetErrorName(code: i32, name: *mut *const c_char) -> i32 {
    *name = match code {
        2 => c"CUDA_ERROR_OUT_OF_MEMORY",
        36 => c"CUDA_ERROR_CALL_REQUIRES_NEWER_DRIVER",
        200 => c"CUDA_ERROR_INVALID_IMAGE",
        209 => c"CUDA_ERROR_NO_BINARY_FOR_GPU",
        218 => c"CUDA_ERROR_INVALID_PTX",
        221 => c"CUDA_ERROR_JIT_COMPILER_NOT_FOUND",
        222 => c"CUDA_ERROR_UNSUPPORTED_PTX_VERSION",
        227 => c"CUDA_ERROR_INSUFFICIENT_LOADER_VERSION",
        300 => c"CUDA_ERROR_INVALID_SOURCE",
        500 => c"CUDA_ERROR_NOT_FOUND",
        803 => c"CUDA_ERROR_SYSTEM_DRIVER_MISMATCH",
        _ => c"CUDA_ERROR_UNKNOWN",
    }.as_ptr();
    0
}

// ---- encoder ----

struct Output {
    bytes: Vec<u8>,
    done: Instant,
}
struct Session {
    number: u32,
    format: u8,
    pass: u8,
    frame: u8,
    free_at: Instant,
    /// One of its calls answered with an error.
    failed: bool,
}
/// Sessions that are open now, and sessions that were set up to encode so far.
static OPEN: AtomicU64 = AtomicU64::new(0);
static SET_UP: AtomicU64 = AtomicU64::new(0);

const HEVC: vs::GUID = vs::GUID { Data1: 0x790cdc88, Data2: 0x4522, Data3: 0x4d7b, Data4: [0x94, 0x25, 0xbd, 0xa9, 0x97, 0x5f, 0x76, 0x03] };
const AV1: vs::GUID = vs::GUID { Data1: 0x0a352289, Data2: 0x0aa7, Data3: 0x4759, Data4: [0x86, 0x2d, 0x5d, 0x15, 0xcd, 0x16, 0xd2, 0x54] };
const H264: vs::GUID = vs::GUID { Data1: 0x6bc82762, Data2: 0x4e63, Data3: 0x4ca4, Data4: [0xaa, 0x85, 0x1e, 0x50, 0xf3, 0x21, 0xf6, 0xbf] };

fn frame_time() -> Duration {
    Duration::from_millis(setting("frame-ms").unwrap_or(if script().recording { 1 } else { 10 }) as u64)
}

unsafe extern "C" fn open_session(_: *mut vs::NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, session: *mut *mut c_void) -> u32 {
    let s = Box::into_raw(Box::new(Session { number: 0, format: 0, pass: 0, frame: 0, free_at: Instant::now(), failed: false }));
    *session = s as *mut c_void;
    if OPEN.fetch_add(1, SeqCst) >= setting("sessions").unwrap_or(12) as u64 {
        (*s).failed = true;
        return setting("beyond-answers").unwrap_or(vs::NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY);
    }
    if let Some(answer) = happens("open-answers") {
        (*s).failed = true;
        return answer;
    }
    if happens("open-hangs").is_some() {
        hang();
    }
    std::thread::sleep(Duration::from_millis(setting("open-ms").unwrap_or(20) as u64));
    0
}
unsafe extern "C" fn formats(_: *mut c_void, out: *mut vs::GUID, _: u32, count: *mut u32) -> u32 {
    [H264, HEVC, AV1].into_iter().enumerate().for_each(|(i, format)| *out.add(i) = format);
    *count = 3;
    0
}
unsafe extern "C" fn preset(session: *mut c_void, _: vs::GUID, _: vs::GUID, _: vs::NV_ENC_TUNING_INFO, _: *mut vs::NV_ENC_PRESET_CONFIG) -> u32 {
    if let Some(answer) = happens("preset-answers") {
        (*(session as *mut Session)).failed = true;
        return answer;
    }
    0
}
unsafe extern "C" fn set_up(session: *mut c_void, params: *mut vs::NV_ENC_INITIALIZE_PARAMS) -> u32 {
    let s = &mut *(session as *mut Session);
    if let Some(answer) = happens("init-answers") {
        s.failed = true;
        return answer;
    }
    s.format = [HEVC, AV1, H264].iter().position(|g| g.Data1 == (*params).encodeGUID.Data1).unwrap() as u8;
    s.number = SET_UP.fetch_add(1, SeqCst) as u32 + 1;
    0
}
unsafe extern "C" fn register(_: *mut c_void, params: *mut vs::NV_ENC_REGISTER_RESOURCE) -> u32 {
    (*params).registeredResource = 8 as *mut c_void;
    0
}
unsafe extern "C" fn unregister(_: *mut c_void, _: *mut c_void) -> u32 {
    0
}
unsafe extern "C" fn new_output(_: *mut c_void, params: *mut vs::NV_ENC_CREATE_BITSTREAM_BUFFER) -> u32 {
    (*params).bitstreamBuffer = Box::into_raw(Box::new(Output { bytes: Vec::new(), done: Instant::now() })) as *mut _;
    0
}
unsafe extern "C" fn free_output(_: *mut c_void, output: vs::NV_ENC_OUTPUT_PTR) -> u32 {
    drop(Box::from_raw(output as *mut Output));
    0
}
unsafe extern "C" fn map(_: *mut c_void, params: *mut vs::NV_ENC_MAP_INPUT_RESOURCE) -> u32 {
    (*params).mappedResource = 16 as *mut _;
    0
}
unsafe extern "C" fn unmap(_: *mut c_void, _: vs::NV_ENC_INPUT_PTR) -> u32 {
    0
}
unsafe extern "C" fn encode(session: *mut c_void, params: *mut vs::NV_ENC_PIC_PARAMS) -> u32 {
    if happens("busy").is_some() {
        return vs::NV_ENC_ERR_ENCODER_BUSY;
    }
    let (s, output) = (&mut *(session as *mut Session), &mut *((*params).outputBitstream as *mut Output));
    if (*params).encodePicFlags & vs::NV_ENC_PIC_FLAG_FORCEIDR != 0 {
        (s.pass, s.frame) = (s.pass + 1, 0);
    }
    output.bytes = (0..40u8).map(|i| i ^ s.format ^ s.pass << 2 ^ s.frame).collect();
    if (s.pass, s.frame) == (3, 5) && listed("session-wrong", s.number) {
        output.bytes[7] ^= 1;
    }
    s.frame += 1;
    output.done = finished(&mut s.free_at, frame_time());
    0
}
unsafe extern "C" fn collect(session: *mut c_void, params: *mut vs::NV_ENC_LOCK_BITSTREAM) -> u32 {
    let output = &mut *((*params).outputBitstream as *mut Output);
    sleep_until(output.done);
    if let Some(answer) = happens("encode-answers") {
        (*(session as *mut Session)).failed = true;
        return answer;
    }
    if happens("encode-hangs").is_some() {
        hang();
    }
    if happens("wrong-frame").is_some() {
        output.bytes[3] ^= 4;
    }
    (*params).bitstreamBufferPtr = output.bytes.as_mut_ptr() as *mut c_void;
    (*params).bitstreamSizeInBytes = output.bytes.len() as u32;
    0
}
unsafe extern "C" fn release(_: *mut c_void, _: vs::NV_ENC_OUTPUT_PTR) -> u32 {
    0
}
unsafe extern "C" fn close_session(session: *mut c_void) -> u32 {
    if (*(session as *mut Session)).failed && began("close-hangs") {
        hang();
    }
    OPEN.fetch_sub(1, SeqCst);
    drop(Box::from_raw(session as *mut Session));
    0
}
unsafe extern "C" fn last_error(_: *mut c_void) -> *const c_char {
    c"".as_ptr()
}

#[no_mangle]
pub unsafe extern "C" fn NvEncodeAPIGetMaxSupportedVersion(version: *mut u32) -> u32 {
    *version = 13 << 4 | 1;
    0
}
#[no_mangle]
pub unsafe extern "C" fn NvEncodeAPICreateInstance(list: *mut vs::NV_ENCODE_API_FUNCTION_LIST) -> u32 {
    let l = &mut *list;
    l.nvEncOpenEncodeSessionEx = Some(open_session);
    l.nvEncGetEncodeGUIDs = Some(formats);
    l.nvEncGetEncodePresetConfigEx = Some(preset);
    l.nvEncInitializeEncoder = Some(set_up);
    l.nvEncRegisterResource = Some(register);
    l.nvEncUnregisterResource = Some(unregister);
    l.nvEncCreateBitstreamBuffer = Some(new_output);
    l.nvEncDestroyBitstreamBuffer = Some(free_output);
    l.nvEncMapInputResource = Some(map);
    l.nvEncUnmapInputResource = Some(unmap);
    l.nvEncEncodePicture = Some(encode);
    l.nvEncLockBitstream = Some(collect);
    l.nvEncUnlockBitstream = Some(release);
    l.nvEncDestroyEncoder = Some(close_session);
    l.nvEncGetLastErrorString = Some(last_error);
    0
}

// ---- decoder ----

const SURFACES: usize = 8;
/// Pictures in one pass of the program's test frames.
const PASS: u32 = 16;

struct Parser {
    params: vs::CUVIDPARSERPARAMS,
    started: bool,
    pictures: usize,
    /// One of its callbacks reported a failure.
    failed: bool,
}
struct Decoder {
    surfaces: [u64; SURFACES],
    shown: u64,
    pictures: u32,
    free_at: Instant,
}

#[no_mangle]
pub unsafe extern "C" fn cuvidCreateVideoParser(parser: *mut *mut c_void, params: *mut vs::CUVIDPARSERPARAMS) -> i32 {
    *parser = Box::into_raw(Box::new(Parser { params: *params, started: false, pictures: 0, failed: false })) as *mut c_void;
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuvidDestroyVideoParser(parser: *mut c_void) -> i32 {
    if (*(parser as *mut Parser)).failed && began("close-hangs") {
        hang();
    }
    drop(Box::from_raw(parser as *mut Parser));
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuvidParseVideoData(parser: *mut c_void, packet: *mut vs::CUVIDSOURCEDATAPACKET) -> i32 {
    let p = &mut *(parser as *mut Parser);
    let (user, refused) = (p.params.pUserData, setting("parser-answers").unwrap_or(0) as i32);
    if !p.started {
        let mut format: vs::CUVIDEOFORMAT = std::mem::zeroed();
        format.codec = p.params.CodecType;
        format.min_num_decode_surfaces = 6;
        (format.coded_width, format.coded_height) = (3840, 2160);
        (format.display_area.right, format.display_area.bottom) = (3840, 2160);
        format.chroma_format = vs::cudaVideoChromaFormat_420;
        if p.params.pfnSequenceCallback.unwrap()(user, &mut format) == 0 {
            p.failed = true;
            return refused;
        }
        p.started = true;
    }
    // Only this file reads the picture's parameters. They hold the encoded data and the surface it goes to.
    let encoded = std::slice::from_raw_parts((*packet).payload, (*packet).payload_size as usize);
    let mut picture: vs::CUVIDPICPARAMS = std::mem::zeroed();
    let inside = &mut picture as *mut vs::CUVIDPICPARAMS as *mut u64;
    *inside = hash(encoded);
    *inside.add(1) = (p.pictures % SURFACES) as u64;
    let mut fine = p.params.pfnDecodePicture.unwrap()(user, &mut picture) != 0;
    // Pictures are displayed one picture late.
    if p.pictures > 0 {
        let mut info: vs::CUVIDPARSERDISPINFO = std::mem::zeroed();
        info.picture_index = ((p.pictures - 1) % SURFACES) as c_int;
        fine &= p.params.pfnDisplayPicture.unwrap()(user, &mut info) != 0;
    }
    p.pictures += 1;
    p.failed |= !fine;
    if fine { 0 } else { refused }
}
#[no_mangle]
pub unsafe extern "C" fn cuvidCreateDecoder(decoder: *mut *mut c_void, _: *mut vs::CUVIDDECODECREATEINFO) -> i32 {
    if let Some(answer) = happens("decoder-answers") {
        return answer as i32;
    }
    std::thread::sleep(Duration::from_millis(20));
    *decoder = Box::into_raw(Box::new(Decoder { surfaces: [0; SURFACES], shown: 0, pictures: 0, free_at: Instant::now() })) as *mut c_void;
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuvidDestroyDecoder(decoder: *mut c_void) -> i32 {
    drop(Box::from_raw(decoder as *mut Decoder));
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuvidDecodePicture(decoder: *mut c_void, picture: *mut vs::CUVIDPICPARAMS) -> i32 {
    if let Some(answer) = happens("decode-answers") {
        return answer as i32;
    }
    let inside = picture as *const u64;
    (*(decoder as *mut Decoder)).surfaces[*inside.add(1) as usize] = *inside;
    0
}
#[no_mangle]
pub unsafe extern "C" fn cuvidMapVideoFrame64(decoder: *mut c_void, surface: c_int, picture: *mut u64, pitch: *mut u32, _: *mut vs::CUVIDPROCPARAMS) -> i32 {
    let d = &mut *(decoder as *mut Decoder);
    sleep_until(finished(&mut d.free_at, frame_time()));
    d.shown = d.surfaces[surface as usize];
    if (d.pictures % PASS == 5 && listed("pass-wrong", d.pictures / PASS + 1)) || happens("wrong-picture").is_some() {
        d.shown ^= 1;
    }
    d.pictures += 1;
    (*picture, *pitch) = (&d.shown as *const u64 as u64, 4096);
    0
}
#[no_mangle]
pub extern "C" fn cuvidUnmapVideoFrame64(_: *mut c_void, _: u64) -> i32 {
    0
}

// ---- sensors ----

#[no_mangle]
pub extern "C" fn nvmlInit_v2() -> u32 {
    if let Some(ms) = setting("sensors-open") {
        std::thread::sleep(Duration::from_millis(ms as u64));
    }
    0
}
#[no_mangle]
pub unsafe extern "C" fn nvmlDeviceGetHandleByIndex_v2(_: u32, device: *mut *mut c_void) -> u32 {
    *device = 1 as *mut c_void;
    0
}
#[no_mangle]
pub unsafe extern "C" fn nvmlDeviceGetName(_: *mut c_void, out: *mut c_char, room: u32) -> u32 {
    if let Some(answer) = setting("name-answers") {
        return answer;
    }
    text(out, room as usize, c"Stand-in card");
    0
}
#[no_mangle]
pub unsafe extern "C" fn nvmlSystemGetDriverVersion(out: *mut c_char, room: u32) -> u32 {
    text(out, room as usize, c"1.0");
    0
}
/// This reading, or a moving one with `sensors-move`: it rises for half a second, is back at this value after one
/// second, and then falls by a tenth of it each second.
fn moving(value: u32) -> u32 {
    if !began("sensors-move") {
        return value;
    }
    let secs = script().start.get_or_init(Instant::now).elapsed().as_secs_f64();
    (value as f64 * (1.0 + 0.1 * (0.5 - (secs - 0.5).abs())).max(0.1)) as u32
}
unsafe fn reading<T>(out: *mut T, value: T) -> u32 {
    if began("sensors-hang") {
        hang();
    }
    if began("sensors-fail") {
        return 15; // NVML_ERROR_GPU_IS_LOST
    }
    *out = value;
    0
}
#[no_mangle]
pub unsafe extern "C" fn nvmlDeviceGetClockInfo(_: *mut c_void, clock: u32, mhz: *mut u32) -> u32 {
    reading(mhz, moving([2800, 2800, 15000, 2400][clock as usize]))
}
#[no_mangle]
pub unsafe extern "C" fn nvmlDeviceGetTemperature(_: *mut c_void, _: u32, degrees: *mut u32) -> u32 {
    if let Some(ms) = setting("sensors-slow") {
        std::thread::sleep(Duration::from_millis(ms as u64));
    }
    reading(degrees, moving(60))
}
#[no_mangle]
pub unsafe extern "C" fn nvmlDeviceGetPowerUsage(_: *mut c_void, milliwatts: *mut u32) -> u32 {
    reading(milliwatts, moving(250_000))
}
/// Answers that the field isn't supported, so the power is read with the call above.
#[no_mangle]
pub extern "C" fn nvmlDeviceGetFieldValues(_: *mut c_void, _: i32, _: *mut c_void) -> u32 {
    3 // NVML_ERROR_NOT_SUPPORTED
}
#[no_mangle]
pub unsafe extern "C" fn nvmlDeviceGetCurrentClocksEventReasons(_: *mut c_void, reasons: *mut u64) -> u32 {
    reading(reasons, 0)
}
#[no_mangle]
pub unsafe extern "C" fn nvmlDeviceGetPerformanceState(_: *mut c_void, state: *mut u32) -> u32 {
    reading(state, 0)
}
#[no_mangle]
pub unsafe extern "C" fn nvmlDeviceGetMemoryInfo(_: *mut c_void, info: *mut [u64; 3]) -> u32 {
    reading(info, [16 << 30, 12 << 30, 4 << 30])
}

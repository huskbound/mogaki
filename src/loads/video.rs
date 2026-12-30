//! The Video load. Hardware encoders and decoders run at full load on 4K video,
//! and every encoded frame and every decoded picture is compared with a reference.
//!
//! - The encoder gives the same bytes for the same input, but they depend on what the session encoded before.
//!   So the reference has one set of hashes per pass ("loop") through the test frames, and sessions restart every
//!   8 loops.
//! - The decoder gives the same pictures on every repeat.
//! - References are recorded on this card before the loads start (`record_references`). Other programs may be using
//!   the card then, so everything is recorded several times. For the encoder three recordings are enough if they are
//!   the same. Otherwise, and for the decoder, there are up to six, and what four of them agree on is right. The
//!   others are reported as wrong data. If no four agree, the load is left out.
//! - The driver can wait forever while it starts a session under load.
//!   Sessions start one at a time, and a start that takes too long is reported as `stuck`, not as a failure.
//! - It may also never return from closing a session or a decoder that has just failed. So nothing that failed is
//!   closed: the failure is reported, and the process ends.

use super::{emit, leave, stop_requested, Fatal, Reason, NO_SESSION_LEFT};
use crate::nv::cuda::{self, kernel_args, DevPtr, Gpu};
use crate::nv::dynlib;
use crate::nv::video_sys as vs;
use serde_json::{json, Value};
use std::ffi::{c_int, c_void, CStr};
use std::cell::{Cell, RefCell};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const GPU_CODE: &[u8] = include_bytes!("../../gpu/video.fatbin");

const WIDTH: u32 = 3840;
const HEIGHT: u32 = 2160;
/// Test frames, encoded in order again and again.
const FRAMES: usize = 16;
/// A session is closed and a new one started after this many passes through the frames.
const LOOPS_PER_SESSION: usize = 8;
/// The encoder gets this many frames ahead before a finished one is collected.
const ENCODE_AHEAD: usize = 4;
const ENCODERS: usize = 4;
const DECODERS: usize = 3;
/// Each format runs this long before the next takes over.
const FORMAT_SECS: f64 = 8.0;
/// A session start that takes longer than this is reported as stuck.
const STUCK_SECS: u64 = 15;
/// Encoders pause for a few seconds whenever their sessions restart. If there is no new frame from the encoders, or
/// none from the decoders, for this long, the load stops reporting progress and the engine counts it as hung.
const SILENT_AFTER_SECS: f64 = 15.0;
/// After a stop request, the load waits this long for a session start that is under way, then exits without it.
const START_AT_THE_STOP: Duration = Duration::from_secs(3);
/// After a driver error the other threads get this long to finish. They may never return from the driver then.
const AFTER_AN_ERROR: Duration = Duration::from_secs(3);
/// If the encoder says it is busy, the load asks again for this long.
const BUSY_FOR: Duration = Duration::from_secs(5);
/// How many recordings are enough if they are all the same, how many are made at most, and how many of those have to
/// agree.
const RECORDINGS: usize = 3;
const MOST_RECORDINGS: usize = 6;
const HAVE_TO_AGREE: usize = 4;
const MAX_DETAILS: usize = 12;

// ---- NVIDIA's encoder interface, version 13.1 (nvEncodeAPI.h) ----

const NVENC_MAJOR: u32 = 13;
const NVENC_MINOR: u32 = 1;
const NVENCAPI_VERSION: u32 = NVENC_MAJOR | (NVENC_MINOR << 24);
const fn struct_version(v: u32) -> u32 {
    NVENCAPI_VERSION | (v << 16) | (0x7 << 28)
}
const FUNCTION_LIST_VER: u32 = struct_version(2);
const OPEN_SESSION_VER: u32 = struct_version(1);
const PRESET_CONFIG_VER: u32 = struct_version(5) | (1 << 31);
const CONFIG_VER: u32 = struct_version(9) | (1 << 31);
const INITIALIZE_PARAMS_VER: u32 = struct_version(7) | (1 << 31);
const REGISTER_RESOURCE_VER: u32 = struct_version(5);
const CREATE_BITSTREAM_BUFFER_VER: u32 = struct_version(1);
const MAP_INPUT_RESOURCE_VER: u32 = struct_version(4);
const PIC_PARAMS_VER: u32 = struct_version(7) | (1 << 31);
const LOCK_BITSTREAM_VER: u32 = struct_version(2) | (1 << 31);
const INFINITE_GOP: u32 = 0xffff_ffff;

const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> vs::GUID {
    vs::GUID { Data1: a, Data2: b, Data3: c, Data4: d }
}
const PRESET_P4: vs::GUID = guid(0x90a7b826, 0xdf06, 0x4862, [0xb9, 0xd2, 0xcd, 0x6d, 0x73, 0xa0, 0x86, 0x81]);

dynlib! {
    struct EncoderLibrary {
        NvEncodeAPIGetMaxSupportedVersion = "NvEncodeAPIGetMaxSupportedVersion": fn(*mut u32) -> u32;
        NvEncodeAPICreateInstance = "NvEncodeAPICreateInstance": fn(*mut vs::NV_ENCODE_API_FUNCTION_LIST) -> u32;
    }
}

dynlib! {
    struct DecoderLibrary {
        cuvidCreateVideoParser = "cuvidCreateVideoParser": fn(*mut *mut c_void, *mut vs::CUVIDPARSERPARAMS) -> i32;
        cuvidParseVideoData = "cuvidParseVideoData": fn(*mut c_void, *mut vs::CUVIDSOURCEDATAPACKET) -> i32;
        cuvidDestroyVideoParser = "cuvidDestroyVideoParser": fn(*mut c_void) -> i32;
        cuvidCreateDecoder = "cuvidCreateDecoder": fn(*mut *mut c_void, *mut vs::CUVIDDECODECREATEINFO) -> i32;
        cuvidDestroyDecoder = "cuvidDestroyDecoder": fn(*mut c_void) -> i32;
        cuvidDecodePicture = "cuvidDecodePicture": fn(*mut c_void, *mut vs::CUVIDPICPARAMS) -> i32;
        cuvidMapVideoFrame = "cuvidMapVideoFrame64": fn(*mut c_void, c_int, *mut u64, *mut u32, *mut vs::CUVIDPROCPARAMS) -> i32;
        cuvidUnmapVideoFrame = "cuvidUnmapVideoFrame64": fn(*mut c_void, u64) -> i32;
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Hevc,
    Av1,
    H264,
}

impl Format {
    const ALL: [Format; 3] = [Format::Hevc, Format::Av1, Format::H264];

    fn name(self) -> &'static str {
        match self {
            Format::Hevc => "hevc",
            Format::Av1 => "av1",
            Format::H264 => "h264",
        }
    }
    fn encoder_guid(self) -> vs::GUID {
        match self {
            Format::Hevc => guid(0x790cdc88, 0x4522, 0x4d7b, [0x94, 0x25, 0xbd, 0xa9, 0x97, 0x5f, 0x76, 0x03]),
            Format::Av1 => guid(0x0a352289, 0x0aa7, 0x4759, [0x86, 0x2d, 0x5d, 0x15, 0xcd, 0x16, 0xd2, 0x54]),
            Format::H264 => guid(0x6bc82762, 0x4e63, 0x4ca4, [0xaa, 0x85, 0x1e, 0x50, 0xf3, 0x21, 0xf6, 0xbf]),
        }
    }
    fn decoder_codec(self) -> vs::cudaVideoCodec {
        match self {
            Format::Hevc => vs::cudaVideoCodec_HEVC,
            Format::Av1 => vs::cudaVideoCodec_AV1,
            Format::H264 => vs::cudaVideoCodec_H264,
        }
    }
}

/// Which of the load's formats a card's encoder has, given what the encoder lists. `without` names formats to leave
/// out even so (`STRESS_VIDEO_WITHOUT=av1`), as on a card that lacks them.
fn offered(listed: &[vs::GUID], without: &str) -> Vec<Format> {
    let left_out = |format: Format| without.split(',').any(|name| name.trim() == format.name());
    Format::ALL.into_iter().filter(|&format| !left_out(format) && listed.iter().any(|g| same_guid(g, &format.encoder_guid()))).collect()
}

fn same_guid(a: &vs::GUID, b: &vs::GUID) -> bool {
    (a.Data1, a.Data2, a.Data3, a.Data4) == (b.Data1, b.Data2, b.Data3, b.Data4)
}

/// What all encoder and decoder threads share.
struct Shared {
    gpu: Gpu,
    encoder_api: vs::NV_ENCODE_API_FUNCTION_LIST,
    decoder_api: &'static DecoderLibrary,
    /// The test frames on the card, in the NV12 layout.
    frames: Vec<DevPtr>,
    pitch: usize,
    hash_kernel: cuda::Kernel,
}
unsafe impl Sync for Shared {}

impl Shared {
    fn open() -> Result<Shared, Fatal> {
        let gpu = Gpu::open().map_err(Fatal::no_cuda)?;
        let unavailable = |e: String| Fatal::could_not_start(e);
        let library = EncoderLibrary::load(crate::os::NVENC).map_err(unavailable)?;
        let decoder_api = DecoderLibrary::load(crate::os::NVDEC).map_err(unavailable)?;
        let mut encoder_api: vs::NV_ENCODE_API_FUNCTION_LIST = unsafe { std::mem::zeroed() };
        encoder_api.version = FUNCTION_LIST_VER;
        unsafe {
            let mut newest = 0u32;
            (library.NvEncodeAPIGetMaxSupportedVersion)(&mut newest);
            if newest < (NVENC_MAJOR << 4 | NVENC_MINOR) {
                return Err(Fatal::unavailable(Reason::DriverTooOld, format!("the NVIDIA driver is too old for the video test (its encoder interface is {}.{}, needed is {NVENC_MAJOR}.{NVENC_MINOR}: driver 610 or newer)", newest >> 4, newest & 15)));
            }
            let status = (library.NvEncodeAPICreateInstance)(&mut encoder_api);
            if status != vs::NV_ENC_SUCCESS {
                return Err(Fatal::could_not_start(format!("the video encoder didn't start (error {status})")));
            }
            let a = &encoder_api;
            let complete = a.nvEncOpenEncodeSessionEx.is_some() && a.nvEncGetEncodeGUIDs.is_some() && a.nvEncGetEncodePresetConfigEx.is_some() && a.nvEncInitializeEncoder.is_some()
                && a.nvEncRegisterResource.is_some() && a.nvEncUnregisterResource.is_some() && a.nvEncCreateBitstreamBuffer.is_some() && a.nvEncDestroyBitstreamBuffer.is_some()
                && a.nvEncMapInputResource.is_some() && a.nvEncUnmapInputResource.is_some() && a.nvEncEncodePicture.is_some() && a.nvEncLockBitstream.is_some()
                && a.nvEncUnlockBitstream.is_some() && a.nvEncDestroyEncoder.is_some() && a.nvEncGetLastErrorString.is_some();
            if !complete {
                return Err(Fatal::unavailable(Reason::DriverTooOld, "the video encoder in this driver lacks functions the test needs"));
            }
        }
        let module = gpu.load_module(GPU_CODE).map_err(|e| Fatal::no_code_for(&gpu.name(), gpu.capability(), &e))?;
        let make_frame = gpu.kernel(module, "gen").map_err(unavailable)?;
        let hash_kernel = gpu.kernel(module, "hashf").map_err(unavailable)?;

        let (width, height) = (WIDTH as i32, HEIGHT as i32);
        let (mut frames, mut pitch) = (Vec::new(), 0usize);
        for number in 0..FRAMES as i32 {
            let mut frame: DevPtr = 0;
            gpu.ck(unsafe { (gpu.api.cuMemAllocPitch)(&mut frame, &mut pitch, WIDTH as usize, HEIGHT as usize * 3 / 2, 16) }, "cuMemAllocPitch").map_err(unavailable)?;
            gpu.launch(make_frame, (WIDTH / 16, HEIGHT * 3 / 2 / 16 + 1), (16, 16), 0, std::ptr::null_mut(), &mut kernel_args![frame, pitch, number, width, height]).map_err(Fatal::first_work)?;
            frames.push(frame);
        }
        gpu.sync().map_err(Fatal::first_work)?;
        Ok(Shared { gpu, encoder_api, decoder_api, frames, pitch, hash_kernel })
    }

    /// The formats this card can encode. RTX 30 cards lack AV1.
    fn formats(&self) -> Result<Vec<Format>, String> {
        let _starting = Starting::begin();
        let api = &self.encoder_api;
        unsafe {
            let mut session: *mut c_void = std::ptr::null_mut();
            let mut open: vs::NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS = std::mem::zeroed();
            (open.version, open.deviceType, open.device, open.apiVersion) = (OPEN_SESSION_VER, vs::NV_ENC_DEVICE_TYPE_CUDA, self.gpu.ctx, NVENCAPI_VERSION);
            // A session that fails is not closed, here as in `Encoder`.
            let status = (api.nvEncOpenEncodeSessionEx.unwrap())(&mut open, &mut session);
            if status != vs::NV_ENC_SUCCESS {
                return Err(format!("the video encoder didn't open a session ({})", encoder_code(status, true)));
            }
            let mut known = [guid(0, 0, 0, [0; 8]); 32];
            let mut count = 0u32;
            let status = (api.nvEncGetEncodeGUIDs.unwrap())(session, known.as_mut_ptr(), known.len() as u32, &mut count);
            if status != vs::NV_ENC_SUCCESS {
                return Err(format!("the video encoder didn't list its formats (error {status})"));
            }
            (api.nvEncDestroyEncoder.unwrap())(session);
            Ok(offered(&known[..count as usize], &crate::variables::VIDEO_WITHOUT.get().unwrap_or_default()))
        }
    }
}

// ---- starting sessions one at a time, and noticing a start that never returns ----

static START_LOCK: Mutex<()> = Mutex::new(());
/// When the session start now in progress began, as given by `clock_ms`, which is never 0. 0: none in progress.
static STARTING_SINCE: AtomicU64 = AtomicU64::new(0);

fn clock_ms() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Held while a session starts.
struct Starting(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

impl Starting {
    fn begin() -> Starting {
        let guard = START_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        STARTING_SINCE.store(clock_ms(), Relaxed);
        Starting(guard)
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        STARTING_SINCE.store(0, Relaxed);
    }
}

/// How long the session start now in progress has been waiting.
fn start_waiting() -> Duration {
    match STARTING_SINCE.load(Relaxed) {
        0 => Duration::ZERO,
        since => Duration::from_millis(clock_ms().saturating_sub(since)),
    }
}

/// A turn of a loop that watches the session starts takes about a tenth of a second. One that takes this long means
/// that the process was held up: the PC slept, or whatever reads its messages kept it waiting.
const HELD_UP: Duration = Duration::from_secs(1);

/// Called at every turn of such a loop. Time in which the process was held up is not time in which the driver didn't
/// answer, so a session start that is in progress began that much later.
///
/// The engine ends a load that has been silent for too long, and moves that limit by the length of a turn that held
/// it up. The start's beginning moves by the same and not to now, so that a start that never returns is still
/// reported before the engine gives up on the load.
fn mind_a_pause(last_turn: &mut Instant) {
    let turn = std::mem::replace(last_turn, Instant::now()).elapsed();
    if turn >= HELD_UP {
        let since = STARTING_SINCE.load(Relaxed);
        if since != 0 {
            // If this fails, that start has ended meanwhile.
            let _ = STARTING_SINCE.compare_exchange(since, later_by(since, turn, clock_ms()), Relaxed, Relaxed);
        }
    }
}

/// When a session start began, for one that began at `since` and was then held up for `turn`: later by that long,
/// and `now` at the latest. All in the milliseconds of `clock_ms`.
fn later_by(since: u64, turn: Duration, now: u64) -> u64 {
    since.saturating_add(turn.as_millis() as u64).min(now)
}

// ---- encoder ----

struct Encoder<'a> {
    shared: &'a Shared,
    session: *mut c_void,
    inputs: Vec<*mut c_void>,
    outputs: Vec<*mut c_void>,
    /// Set once the driver has answered a call of this session with an error. Such a session is not closed: the
    /// driver may never return from that, and the error has to be reported.
    left_open: Cell<bool>,
}

impl<'a> Encoder<'a> {
    /// Opens a session: preset P4, low latency, constant quality 26, no automatic key frames. The caller has waited
    /// for its turn to start one.
    fn open(shared: &'a Shared, format: Format, _turn: Starting) -> Result<Encoder<'a>, String> {
        let api = &shared.encoder_api;
        let mut e = Encoder { shared, session: std::ptr::null_mut(), inputs: Vec::new(), outputs: Vec::new(), left_open: Cell::new(false) };
        unsafe {
            let mut open: vs::NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS = std::mem::zeroed();
            (open.version, open.deviceType, open.device, open.apiVersion) = (OPEN_SESSION_VER, vs::NV_ENC_DEVICE_TYPE_CUDA, shared.gpu.ctx, NVENCAPI_VERSION);
            let status = (api.nvEncOpenEncodeSessionEx.unwrap())(&mut open, &mut e.session);
            e.check(status, OPENING)?;

            let mut preset: Box<vs::NV_ENC_PRESET_CONFIG> = Box::new(std::mem::zeroed());
            preset.version = PRESET_CONFIG_VER;
            preset.presetCfg.version = CONFIG_VER;
            let status = (api.nvEncGetEncodePresetConfigEx.unwrap())(e.session, format.encoder_guid(), PRESET_P4, vs::NV_ENC_TUNING_INFO_LOW_LATENCY, &mut *preset);
            e.check(status, "get preset")?;
            let config = &mut preset.presetCfg;
            config.gopLength = INFINITE_GOP;
            config.frameIntervalP = 1;
            config.rcParams.rateControlMode = vs::NV_ENC_PARAMS_RC_CONSTQP;
            config.rcParams.constQP = vs::NV_ENC_QP { qpInterP: 26, qpInterB: 26, qpIntra: 26 };
            match format {
                Format::Hevc => config.encodeCodecConfig.hevcConfig.idrPeriod = INFINITE_GOP,
                Format::Av1 => config.encodeCodecConfig.av1Config.idrPeriod = INFINITE_GOP,
                Format::H264 => config.encodeCodecConfig.h264Config.idrPeriod = INFINITE_GOP,
            }

            let mut init: Box<vs::NV_ENC_INITIALIZE_PARAMS> = Box::new(std::mem::zeroed());
            init.version = INITIALIZE_PARAMS_VER;
            init.encodeGUID = format.encoder_guid();
            init.presetGUID = PRESET_P4;
            init.tuningInfo = vs::NV_ENC_TUNING_INFO_LOW_LATENCY;
            (init.encodeWidth, init.encodeHeight, init.darWidth, init.darHeight) = (WIDTH, HEIGHT, WIDTH, HEIGHT);
            (init.frameRateNum, init.frameRateDen) = (60, 1);
            init.enablePTD = 1; // the encoder decides the picture types
            init.encodeConfig = config as *mut vs::NV_ENC_CONFIG;
            let status = (api.nvEncInitializeEncoder.unwrap())(e.session, &mut *init);
            e.check(status, "initialize")?;

            for frame in &shared.frames {
                let mut register: vs::NV_ENC_REGISTER_RESOURCE = std::mem::zeroed();
                register.version = REGISTER_RESOURCE_VER;
                register.resourceType = vs::NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR;
                register.resourceToRegister = *frame as *mut c_void;
                (register.width, register.height, register.pitch) = (WIDTH, HEIGHT, shared.pitch as u32);
                register.bufferFormat = vs::NV_ENC_BUFFER_FORMAT_NV12;
                register.bufferUsage = vs::NV_ENC_INPUT_IMAGE;
                let status = (api.nvEncRegisterResource.unwrap())(e.session, &mut register);
                e.check(status, "register frame")?;
                e.inputs.push(register.registeredResource);

                let mut create: vs::NV_ENC_CREATE_BITSTREAM_BUFFER = std::mem::zeroed();
                create.version = CREATE_BITSTREAM_BUFFER_VER;
                let status = (api.nvEncCreateBitstreamBuffer.unwrap())(e.session, &mut create);
                e.check(status, "create output buffer")?;
                e.outputs.push(create.bitstreamBuffer);
            }
        }
        Ok(e)
    }

    fn check(&self, status: u32, what: &str) -> Result<(), String> {
        if status == vs::NV_ENC_SUCCESS {
            return Ok(());
        }
        self.left_open.set(true);
        let mut text = String::new();
        if !self.session.is_null() {
            unsafe {
                let p = (self.shared.encoder_api.nvEncGetLastErrorString.unwrap())(self.session);
                if !p.is_null() {
                    text = CStr::from_ptr(p).to_string_lossy().into_owned();
                }
            }
        }
        Err(format!("the encoder reported {} ({what}) {text}", encoder_code(status, what == OPENING)).trim_end().to_string())
    }

    /// Encodes the test frames once, in order. Each encoded frame goes to `take` with its number as soon as it is
    /// there, so frames that came before an encoder error are checked too.
    fn encode_loop(&mut self, mut take: impl FnMut(usize, &[u8])) -> Result<(), String> {
        let api = &self.shared.encoder_api;
        let mut mapped = [std::ptr::null_mut::<c_void>(); FRAMES];
        for i in 0..FRAMES + ENCODE_AHEAD {
            if i < FRAMES {
                unsafe {
                    let mut map: vs::NV_ENC_MAP_INPUT_RESOURCE = std::mem::zeroed();
                    map.version = MAP_INPUT_RESOURCE_VER;
                    map.registeredResource = self.inputs[i];
                    let status = (api.nvEncMapInputResource.unwrap())(self.session, &mut map);
                    self.check(status, "map frame")?;
                    mapped[i] = map.mappedResource;

                    let mut picture: Box<vs::NV_ENC_PIC_PARAMS> = Box::new(std::mem::zeroed());
                    picture.version = PIC_PARAMS_VER;
                    picture.inputBuffer = map.mappedResource;
                    picture.bufferFmt = vs::NV_ENC_BUFFER_FORMAT_NV12;
                    (picture.inputWidth, picture.inputHeight, picture.inputPitch) = (WIDTH, HEIGHT, self.shared.pitch as u32);
                    picture.outputBitstream = self.outputs[i];
                    picture.pictureStruct = vs::NV_ENC_PIC_STRUCT_FRAME;
                    picture.inputTimeStamp = i as u64;
                    if i == 0 {
                        // Each pass starts with a key frame, so the passes can be decoded one after another.
                        picture.encodePicFlags = vs::NV_ENC_PIC_FLAG_FORCEIDR | vs::NV_ENC_PIC_FLAG_OUTPUT_SPSPPS;
                    }
                    let asked = Instant::now();
                    let status = loop {
                        let status = (api.nvEncEncodePicture.unwrap())(self.session, &mut *picture);
                        // "Busy" isn't an error: ask again in a few milliseconds.
                        if status != vs::NV_ENC_ERR_ENCODER_BUSY || asked.elapsed() > BUSY_FOR {
                            break status;
                        }
                        std::thread::sleep(Duration::from_millis(3));
                    };
                    self.check(status, "encode")?;
                }
            }
            if i >= ENCODE_AHEAD {
                let done = i - ENCODE_AHEAD;
                unsafe {
                    let mut lock: Box<vs::NV_ENC_LOCK_BITSTREAM> = Box::new(std::mem::zeroed());
                    lock.version = LOCK_BITSTREAM_VER;
                    lock.outputBitstream = self.outputs[done];
                    let status = (api.nvEncLockBitstream.unwrap())(self.session, &mut *lock); // waits until the frame is encoded
                    self.check(status, "collect encoded frame")?;
                    let bytes = std::slice::from_raw_parts(lock.bitstreamBufferPtr as *const u8, lock.bitstreamSizeInBytes as usize);
                    WORKED.fetch_add(1, Relaxed);
                    take(done, bytes);
                    let status = (api.nvEncUnlockBitstream.unwrap())(self.session, self.outputs[done]);
                    self.check(status, "release encoded frame")?;
                    let status = (api.nvEncUnmapInputResource.unwrap())(self.session, mapped[done]);
                    self.check(status, "unmap frame")?;
                }
            }
        }
        Ok(())
    }
}

impl Drop for Encoder<'_> {
    fn drop(&mut self) {
        if self.session.is_null() || self.left_open.get() {
            return;
        }
        let api = &self.shared.encoder_api;
        unsafe {
            for input in &self.inputs {
                (api.nvEncUnregisterResource.unwrap())(self.session, *input);
            }
            for output in &self.outputs {
                (api.nvEncDestroyBitstreamBuffer.unwrap())(self.session, *output);
            }
            (api.nvEncDestroyEncoder.unwrap())(self.session);
        }
    }
}

/// The step of an encoder's set-up that takes one of the sessions it allows.
const OPENING: &str = "open session";

/// An encoder's error code as text. A shortage is named, because the engine treats it differently.
fn encoder_code(status: u32, opening: bool) -> String {
    match status {
        vs::NV_ENC_ERR_OUT_OF_MEMORY => "NV_ENC_ERR_OUT_OF_MEMORY".to_string(),
        // What drivers from 615 on answer when one session too many is opened.
        vs::NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY if opening => format!("error {status}: {NO_SESSION_LEFT}"),
        _ => format!("error {status}"),
    }
}

/// Encoded frames and decoded pictures so far, of all threads. While references are recorded, the load reports
/// progress only as long as this grows.
static WORKED: AtomicU64 = AtomicU64::new(0);

/// FNV-style hash of an encoded frame, eight bytes at a time.
fn hash_bytes(bytes: &[u8]) -> u64 {
    const PRIME: u64 = 1099511628211;
    let mut h: u64 = 1469598103934665603;
    let (chunks, rest) = bytes.as_chunks::<8>();
    for chunk in chunks {
        h = (h ^ u64::from_le_bytes(*chunk)).wrapping_mul(PRIME);
        h ^= h >> 29;
    }
    for byte in rest {
        h = (h ^ *byte as u64).wrapping_mul(PRIME);
    }
    h
}

// ---- decoder ----

/// Counts shared between the threads of one format, and the first few mismatches in full.
#[derive(Default)]
struct Stats {
    frames: AtomicU64,
    wrong: AtomicU64,
    details: Mutex<Vec<Value>>,
}

impl Stats {
    fn wrong_frame(&self, detail: Value) {
        self.wrong.fetch_add(1, Relaxed);
        let mut details = self.details.lock().unwrap();
        if details.len() < MAX_DETAILS {
            details.push(detail);
        }
    }
}

/// NVIDIA's parser splits the stream into pictures and calls back. The decoder decodes them on the card.
///
/// The parser keeps a pointer to this struct, and the callbacks use it while `feed` runs. So it is shared (`Rc`), and
/// what the callbacks change is in cells. Otherwise the compiler could assume that nothing else changes it, and an
/// error stored by a callback could be lost.
struct Decoder<'a> {
    shared: &'a Shared,
    format: Format,
    parser: Cell<*mut c_void>,
    decoder: Cell<*mut c_void>,
    stream: cuda::Stream,
    hash_on_card: DevPtr,
    hash_on_host: *mut u64,
    width: Cell<i32>,
    height: Cell<i32>,
    /// Pictures that came out so far.
    pictures: Cell<usize>,
    seen: Seen<'a>,
    failed: RefCell<Option<String>>,
    /// As an encoder's: nothing of a decoder that failed is closed. True until its set-up is done, too.
    left_open: Cell<bool>,
}

/// What is done with a decoded picture's hash.
enum Seen<'a> {
    /// It is kept, while the reference is recorded.
    Kept(RefCell<Vec<u64>>),
    /// It is compared with the reference, one hash for each picture of a pass.
    Compared(&'a [u64], &'a Stats),
}

impl<'a> Decoder<'a> {
    fn new(shared: &'a Shared, format: Format, seen: Seen<'a>) -> Result<Rc<Decoder<'a>>, String> {
        let gpu = &shared.gpu;
        let null = std::ptr::null_mut;
        let mut d = Decoder { shared, format, parser: Cell::new(null()), decoder: Cell::new(null()), stream: null(), hash_on_card: 0, hash_on_host: std::ptr::null_mut(),
            width: Cell::new(0), height: Cell::new(0), pictures: Cell::new(0), seen, failed: RefCell::new(None), left_open: Cell::new(true) };
        unsafe {
            gpu.ck((gpu.api.cuStreamCreate)(&mut d.stream, 0), "cuStreamCreate")?;
            d.hash_on_card = gpu.alloc(8)?;
            let mut host: *mut c_void = std::ptr::null_mut();
            gpu.ck((gpu.api.cuMemAllocHost)(&mut host, 8), "cuMemAllocHost")?;
            d.hash_on_host = host as *mut u64;

            let d = Rc::new(d);
            let mut params: vs::CUVIDPARSERPARAMS = std::mem::zeroed();
            params.CodecType = format.decoder_codec();
            params.ulMaxNumDecodeSurfaces = 8;
            params.ulMaxDisplayDelay = 1;
            params.pUserData = Rc::as_ptr(&d) as *mut c_void;
            params.pfnSequenceCallback = Some(on_sequence);
            params.pfnDecodePicture = Some(on_picture);
            params.pfnDisplayPicture = Some(on_display);
            let mut parser = std::ptr::null_mut();
            let r = (shared.decoder_api.cuvidCreateVideoParser)(&mut parser, &mut params);
            if r != 0 {
                return Err(format!("the decoder's parser didn't start ({})", decoder_code(r)));
            }
            d.parser.set(parser);
            d.left_open.set(false);
            Ok(d)
        }
    }

    /// Decodes one pass of encoded frames. Every picture that comes out is hashed, and then kept or compared.
    fn feed(&self, encoded: &[Vec<u8>]) -> Result<(), String> {
        for frame in encoded {
            let mut packet: vs::CUVIDSOURCEDATAPACKET = unsafe { std::mem::zeroed() };
            packet.payload = frame.as_ptr();
            packet.payload_size = frame.len() as vs::tcu_ulong;
            packet.flags = vs::CUVID_PKT_ENDOFPICTURE as vs::tcu_ulong;
            let r = unsafe { (self.shared.decoder_api.cuvidParseVideoData)(self.parser.get(), &mut packet) };
            // A callback's error is reported first: it says more than the parser's, and the parser may report none.
            if let Some(message) = self.failed.take() {
                self.left_open.set(true);
                return Err(message);
            }
            if r != 0 {
                self.left_open.set(true);
                return Err(format!("the decoder reported {}", decoder_code(r)));
            }
        }
        Ok(())
    }

    /// Keeps a callback's error. Only the first, which is the cause of any that follow.
    fn fail(&self, message: String) {
        self.failed.borrow_mut().get_or_insert(message);
    }

    /// Hashes a decoded picture where it is, on the card.
    fn hash_picture(&self, picture: DevPtr, pitch: u32) -> Result<u64, String> {
        let gpu = &self.shared.gpu;
        let (pitch, width, rows, hash_on_card) = (pitch as usize, self.width.get(), self.height.get() * 3 / 2, self.hash_on_card);
        unsafe {
            *self.hash_on_host = 0;
            gpu.ck((gpu.api.cuMemsetD8Async)(hash_on_card, 0, 8, self.stream), "cuMemsetD8Async")?;
            gpu.launch(self.shared.hash_kernel, ((rows as u32).div_ceil(8), 1), (64, 8), 0, self.stream, &mut kernel_args![picture, pitch, width, rows, hash_on_card])?;
            gpu.ck((gpu.api.cuMemcpyDtoHAsync)(self.hash_on_host as *mut c_void, hash_on_card, 8, self.stream), "cuMemcpyDtoHAsync")?;
            gpu.ck((gpu.api.cuStreamSynchronize)(self.stream), "cuStreamSynchronize")?;
            Ok(*self.hash_on_host)
        }
    }
}

impl Drop for Decoder<'_> {
    fn drop(&mut self) {
        if self.left_open.get() {
            return;
        }
        let (gpu, api) = (&self.shared.gpu, self.shared.decoder_api);
        unsafe {
            if !self.parser.get().is_null() {
                (api.cuvidDestroyVideoParser)(self.parser.get());
            }
            if !self.decoder.get().is_null() {
                (api.cuvidDestroyDecoder)(self.decoder.get());
            }
            if !self.stream.is_null() {
                (gpu.api.cuStreamDestroy)(self.stream);
            }
            if self.hash_on_card != 0 {
                (gpu.api.cuMemFree)(self.hash_on_card);
            }
            if !self.hash_on_host.is_null() {
                (gpu.api.cuMemFreeHost)(self.hash_on_host as *mut c_void);
            }
        }
    }
}

/// The parser found the stream's size and format: create the decoder for it.
unsafe extern "C" fn on_sequence(user: *mut c_void, format: *mut vs::CUVIDEOFORMAT) -> c_int {
    let d = &*(user as *const Decoder);
    let f = &*format;
    let surfaces = (f.min_num_decode_surfaces as u32).max(8);
    if d.decoder.get().is_null() {
        d.width.set(f.display_area.right - f.display_area.left);
        d.height.set(f.display_area.bottom - f.display_area.top);
        let mut create: vs::CUVIDDECODECREATEINFO = std::mem::zeroed();
        create.ulWidth = f.coded_width as vs::tcu_ulong;
        create.ulHeight = f.coded_height as vs::tcu_ulong;
        create.ulMaxWidth = create.ulWidth;
        create.ulMaxHeight = create.ulHeight;
        create.ulNumDecodeSurfaces = surfaces as vs::tcu_ulong;
        create.CodecType = f.codec;
        create.ChromaFormat = f.chroma_format;
        create.ulCreationFlags = vs::cudaVideoCreate_PreferCUVID as vs::tcu_ulong;
        create.OutputFormat = vs::cudaVideoSurfaceFormat_NV12;
        create.DeinterlaceMode = vs::cudaVideoDeinterlaceMode_Weave;
        create.ulTargetWidth = d.width.get() as vs::tcu_ulong;
        create.ulTargetHeight = d.height.get() as vs::tcu_ulong;
        create.ulNumOutputSurfaces = 2;
        let mut decoder = std::ptr::null_mut();
        let r = {
            let _starting = Starting::begin();
            (d.shared.decoder_api.cuvidCreateDecoder)(&mut decoder, &mut create)
        };
        if r != 0 {
            d.fail(format!("the decoder didn't start ({})", decoder_code(r)));
            return 0;
        }
        d.decoder.set(decoder);
    }
    surfaces as c_int
}

/// The parser has one picture ready to decode.
unsafe extern "C" fn on_picture(user: *mut c_void, picture: *mut vs::CUVIDPICPARAMS) -> c_int {
    let d = &*(user as *const Decoder);
    let r = (d.shared.decoder_api.cuvidDecodePicture)(d.decoder.get(), picture);
    if r != 0 {
        d.fail(format!("the decoder reported {} for a picture", decoder_code(r)));
        return 0;
    }
    1
}

/// A decoded picture is ready, in display order: hash it and compare.
unsafe extern "C" fn on_display(user: *mut c_void, info: *mut vs::CUVIDPARSERDISPINFO) -> c_int {
    let d = &*(user as *const Decoder);
    if info.is_null() {
        return 1;
    }
    let api = d.shared.decoder_api;
    let mut options: vs::CUVIDPROCPARAMS = std::mem::zeroed();
    options.progressive_frame = 1;
    options.output_stream = d.stream as vs::CUstream;
    let (mut picture, mut pitch) = (0u64, 0u32);
    let r = (api.cuvidMapVideoFrame)(d.decoder.get(), (*info).picture_index, &mut picture, &mut pitch, &mut options);
    if r != 0 {
        d.fail(format!("the decoder reported {} when handing over a picture", decoder_code(r)));
        return 0;
    }
    let number = d.pictures.replace(d.pictures.get() + 1);
    WORKED.fetch_add(1, Relaxed);
    match d.hash_picture(picture, pitch) {
        Err(message) => d.fail(message),
        Ok(hash) => match &d.seen {
            Seen::Kept(hashes) => hashes.borrow_mut().push(hash),
            Seen::Compared(reference, stats) => {
                let right = reference[number % FRAMES];
                if hash != right {
                    // Hash the same picture again. If that comes out right, the picture was fine and the hashing went
                    // wrong, which points at the shader cores instead of the decoder.
                    let again = d.hash_picture(picture, pitch).ok();
                    stats.wrong_frame(json!({"part": "decoder", "format": d.format.name(), "picture": number, "second_hash": if again == Some(right) { "correct" } else { "wrong" }}));
                }
                stats.frames.fetch_add(1, Relaxed);
            }
        },
    }
    let r = (api.cuvidUnmapVideoFrame)(d.decoder.get(), picture);
    if r != 0 {
        d.fail(format!("the decoder reported {} when taking a picture back", decoder_code(r)));
    }
    let failed = d.failed.borrow().is_some();
    if failed { 0 } else { 1 }
}

// ---- references ----

/// What correct output looks like for one format on this card and driver.
struct Reference {
    /// One pass of encoded frames, which the decoders decode again and again.
    encoded: Vec<Vec<u8>>,
    /// Hash of every encoded frame, for each pass of a session.
    encoder_hashes: Vec<[u64; FRAMES]>,
    /// Hash of every decoded picture of the pass in `encoded`.
    decoder_hashes: Vec<u64>,
}

const FILE_MAGIC: &[u8; 8] = b"MOGAREF1";

/// Recordings of one thing: the right one, and those that differ from it.
struct Agreed<T> {
    right: T,
    recordings: usize,
    odd: Vec<T>,
}

/// Makes recordings of the same thing until it is clear which is right. If the first `RECORDINGS` are the same, that
/// is the right one. Otherwise it makes up to `MOST_RECORDINGS`, until `HAVE_TO_AGREE` are the same, and the others
/// are wrong. Returns None as soon as that many can no longer agree.
fn agree<T: PartialEq, E>(mut record: impl FnMut() -> Result<T, E>) -> Result<Option<Agreed<T>>, E> {
    let mut kinds: Vec<(T, usize)> = Vec::new();
    for recordings in 1..=MOST_RECORDINGS {
        let new = record()?;
        match kinds.iter_mut().find(|(known, _)| *known == new) {
            Some((_, times)) => *times += 1,
            None => kinds.push((new, 1)),
        }
        let most = kinds.iter().map(|(_, times)| *times).max().unwrap_or(0);
        if most == HAVE_TO_AGREE || (kinds.len() == 1 && recordings == RECORDINGS) {
            let right = kinds.iter().position(|(_, times)| *times == most).expect("one of them has the most");
            let right = kinds.swap_remove(right).0;
            // A wrong recording that came twice is listed once: it is one fault, seen twice.
            return Ok(Some(Agreed { right, recordings, odd: kinds.into_iter().map(|(odd, _)| odd).collect() }));
        }
        if most + MOST_RECORDINGS - recordings < HAVE_TO_AGREE {
            break;
        }
    }
    Ok(None)
}

/// What an encoder made in one session. Two sessions are equal if all their frames are.
struct Session {
    hashes: Vec<[u64; FRAMES]>,
    /// The frames of the first pass.
    encoded: Vec<Vec<u8>>,
}

impl PartialEq for Session {
    fn eq(&self, other: &Session) -> bool {
        self.hashes == other.hashes
    }
}

impl Session {
    /// Records what a session that was just opened makes.
    fn record(mut encoder: Encoder<'_>) -> Result<Session, String> {
        let mut session = Session { hashes: vec![[0; FRAMES]; LOOPS_PER_SESSION], encoded: Vec::new() };
        for pass in 0..LOOPS_PER_SESSION {
            encoder.encode_loop(|frame, bytes| {
                session.hashes[pass][frame] = hash_bytes(bytes);
                if pass == 0 {
                    session.encoded.push(bytes.to_vec());
                }
            })?;
        }
        Ok(session)
    }
}

impl Reference {
    /// Records the reference. Recordings that differ from it are reported as wrong data. `folder` is where the
    /// references are saved.
    fn record(shared: &Shared, format: Format, folder: &Path) -> Result<Reference, Fatal> {
        let name = format.name();
        let cannot_tell = |part: &str| Fatal::unreproducible(format!("fewer than {HAVE_TO_AGREE} of {MOST_RECORDINGS} recordings of the {name} {part} agree, so there is nothing to compare against"));
        // A driver that doesn't take one of the load's settings refuses it when the first session of a format is set
        // up, before the card has encoded anything in that format. So a failure there means that the load can't
        // run. Once a session was set up, the same answer is an error of the card. A recording that hung is started
        // again in the same folder, and what the one before it did counts too: a file there says that the format was
        // set up.
        let set_up = folder.join(format!("{name}.set-up"));
        let mut never_set_up = std::fs::symlink_metadata(&set_up).is_err();
        let session = agree(|| {
            let encoder = Encoder::open(shared, format, Starting::begin()).map_err(|e| if never_set_up { Fatal::could_not_start(format!("{name}: {e}")) } else { Fatal::driver(format!("{name}: {e}")) })?;
            if std::mem::take(&mut never_set_up) {
                // Created as a new file, like a reference: nothing is written through a link that lies in its place.
                let _ = std::fs::File::options().write(true).create_new(true).open(&set_up);
            }
            Session::record(encoder).map_err(|e| Fatal::driver(format!("{name}: {e}")))
        })?.ok_or_else(|| cannot_tell("encoder"))?;
        for odd in &session.odd {
            let wrong: Vec<(usize, usize)> = (0..LOOPS_PER_SESSION * FRAMES).map(|i| (i / FRAMES, i % FRAMES)).filter(|&(pass, frame)| odd.hashes[pass][frame] != session.right.hashes[pass][frame]).collect();
            report_odd_recording(format, "encoder", session.recordings, wrong.len(), wrong.iter().map(|(pass, frame)| json!({"part": "encoder", "format": name, "pass": pass, "frame": frame})).collect());
        }

        // The decoder makes all its recordings in one go, one per pass through the frames. The last pictures of a
        // pass come out during the next one, so there is one more pass.
        let decoder = Decoder::new(shared, format, Seen::Kept(RefCell::default())).map_err(|e| Fatal::driver(format!("{name}: {e}")))?;
        for _ in 0..=MOST_RECORDINGS {
            decoder.feed(&session.right.encoded).map_err(|e| Fatal::driver(format!("{name}: {e}")))?;
        }
        let Seen::Kept(pictures) = &decoder.seen else { unreachable!("it was told to keep them") };
        let pictures = pictures.take();
        if pictures.len() < MOST_RECORDINGS * FRAMES {
            return Err(Fatal::unreproducible(format!("the {name} decoder gave only {} pictures for {MOST_RECORDINGS} passes of {FRAMES}", pictures.len())));
        }
        // All six were made, so four of them have to agree.
        let passes: Vec<Vec<u64>> = pictures.as_chunks::<FRAMES>().0.iter().take(MOST_RECORDINGS).map(|pass| pass.to_vec()).collect();
        let right = passes.iter().find(|pass| passes.iter().filter(|other| other == pass).count() >= HAVE_TO_AGREE).ok_or_else(|| cannot_tell("decoder"))?;
        for (pass, odd) in passes.iter().enumerate().filter(|(_, pass)| *pass != right) {
            let wrong: Vec<usize> = (0..FRAMES).filter(|&frame| odd[frame] != right[frame]).collect();
            report_odd_recording(format, "decoder", MOST_RECORDINGS, wrong.len(), wrong.iter().map(|frame| json!({"part": "decoder", "format": name, "pass": pass, "frame": frame})).collect());
        }
        Ok(Reference { encoder_hashes: session.right.hashes.clone(), decoder_hashes: right.clone(), encoded: session.right.encoded })
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        let mut out = Vec::from(FILE_MAGIC);
        let mut put = |v: u64| out.extend_from_slice(&v.to_le_bytes());
        put(self.encoded.len() as u64);
        self.encoded.iter().for_each(|frame| put(frame.len() as u64));
        self.encoder_hashes.iter().flatten().chain(&self.decoder_hashes).for_each(|h| put(*h));
        self.encoded.iter().for_each(|frame| out.extend_from_slice(frame));
        // The folder lies where other users of the PC may be able to write. So the file is a new one, and nothing
        // is written through a link that lies in its place. A recording that was started again finds its own
        // earlier file there, which is why what lies in its place is removed first.
        let _ = std::fs::remove_file(path);
        std::fs::File::options().write(true).create_new(true).open(path)?.write_all(&out)
    }

    fn load(path: &Path) -> Option<Reference> {
        let data = std::fs::read(path).ok()?;
        let mut file = Cursor(data.strip_prefix(FILE_MAGIC)?);
        if file.number()? != FRAMES as u64 {
            return None;
        }
        let sizes: Vec<u64> = (0..FRAMES).map(|_| file.number()).collect::<Option<_>>()?;
        let mut encoder_hashes = vec![[0u64; FRAMES]; LOOPS_PER_SESSION];
        for pass in encoder_hashes.iter_mut() {
            for h in pass.iter_mut() {
                *h = file.number()?;
            }
        }
        let decoder_hashes: Vec<u64> = (0..FRAMES).map(|_| file.number()).collect::<Option<_>>()?;
        let encoded: Vec<Vec<u8>> = sizes.iter().map(|n| file.take(*n as usize).map(<[u8]>::to_vec)).collect::<Option<_>>()?;
        Some(Reference { encoded, encoder_hashes, decoder_hashes })
    }
}

/// Reads a reference file front to back.
struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, bytes: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(bytes)?;
        self.0 = tail;
        Some(head)
    }
    fn number(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
}

/// Emits an `error` message for a recording that differs from the right one.
fn report_odd_recording(format: Format, part: &str, recordings: usize, wrong: usize, mut details: Vec<Value>) {
    details.truncate(MAX_DETAILS);
    emit(json!({"type": "error", "count": wrong, "details": details,
        "what": format!("{}: one of {recordings} recordings of the {part} differed from the others in {wrong} frames", format.name())}));
}

fn reference_folder(args: &[String]) -> Result<PathBuf, Fatal> {
    match args {
        [flag, folder, ..] if flag == "--dir" => Ok(PathBuf::from(folder)),
        _ => Err(Fatal::could_not_start("the video load needs --dir <folder for references>")),
    }
}

/// A decoder result as text. Out of memory is named, because the engine treats it differently.
fn decoder_code(result: i32) -> String {
    if result == cuda::OUT_OF_MEMORY { "CUDA_ERROR_OUT_OF_MEMORY".to_string() } else { format!("error {result}") }
}

/// Emits `stuck` if a session start has been waiting too long. Returns true if so.
fn report_if_stuck(reported: &mut bool) -> bool {
    let stuck = start_waiting() > Duration::from_secs(STUCK_SECS);
    if stuck && !*reported {
        *reported = true;
        emit(json!({"type": "stuck", "what": format!("the driver has not answered a request to start a video session for {STUCK_SECS} seconds")}));
    }
    stuck
}

/// `mogaki load video-ref --dir <folder>`: records a reference for every format the card can encode, then exits.
pub fn record_references(args: &[String]) -> Result<(), Fatal> {
    let folder = reference_folder(args)?;
    let shared = Shared::open()?;
    emit(json!({"type": "ready", "info": format!("{} test frames of {WIDTH} x {HEIGHT}", FRAMES)}));
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| -> Result<(), Fatal> {
            shared.gpu.use_on_this_thread().map_err(Fatal::driver)?;
            let formats = shared.formats().map_err(Fatal::could_not_start)?;
            if formats.is_empty() {
                return Err(Fatal::unavailable(Reason::CardNotSupported, "this card has no hardware encoder for HEVC, AV1 or H.264"));
            }
            for format in formats {
                let reference = Reference::record(&shared, format, &folder)?;
                let megabytes = reference.encoded.iter().map(Vec::len).sum::<usize>() as f64 / 1e6;
                reference.save(&folder.join(format!("{}.bin", format.name()))).map_err(|e| Fatal::could_not_start(format!("couldn't save a reference: {e}")))?;
                emit(json!({"type": "progress", "speed": 0.0, "recorded": format.name(), "reference_mb": megabytes}));
            }
            Ok(())
        });
        // Keep the engine informed while the worker runs, and tell it if the driver stops answering. If no new frame
        // comes and no session is being started, nothing is sent, and the engine counts the load as hung.
        let (mut reported, mut last, mut worked, mut turn) = (false, Instant::now(), 0, Instant::now());
        while !worker.is_finished() {
            std::thread::sleep(Duration::from_millis(100));
            mind_a_pause(&mut turn);
            if stop_requested() {
                leave(Ok(())); // half a recording is of no use
            }
            if !report_if_stuck(&mut reported) && last.elapsed().as_secs_f64() >= 1.0 {
                let now = WORKED.load(Relaxed);
                if now > worked || start_waiting() > Duration::ZERO {
                    emit(json!({"type": "progress", "speed": 0.0}));
                }
                (last, worked) = (Instant::now(), now);
            }
        }
        worker.join().unwrap()
    })
}

/// `mogaki load video --dir <folder>`: runs encoders and decoders against the references in the folder until told to
/// stop.
pub fn run(args: &[String]) -> Result<(), Fatal> {
    let folder = reference_folder(args)?;
    let shared = Shared::open()?;
    let mut references: Vec<(Format, Reference)> = Format::ALL.into_iter().filter_map(|f| Some((f, Reference::load(&folder.join(format!("{}.bin", f.name())))?))).collect();
    if references.is_empty() {
        return Err(Fatal::could_not_start("no video references were found"));
    }
    if super::inject_fault("video") {
        references[0].1.encoder_hashes[1][3] ^= 1; // a wrong reference on purpose, to show that the check works
    }
    let names: Vec<_> = references.iter().map(|(f, _)| f.name()).collect();
    emit(json!({"type": "ready", "info": format!("{} at {WIDTH} x {HEIGHT}, {ENCODERS} encoders and {DECODERS} decoders", names.join(", "))}));

    let mut total_wrong = 0u64;
    let mut moved = Moved { encoders: Instant::now(), decoders: Instant::now() };
    while !stop_requested() {
        for (format, reference) in &references {
            run_format(&shared, *format, reference, &mut total_wrong, &mut moved)?;
            if stop_requested() {
                break;
            }
        }
    }
    Ok(())
}

/// When the last frame came from any encoder, and from any decoder.
struct Moved {
    encoders: Instant,
    decoders: Instant,
}

fn run_format(shared: &Shared, format: Format, reference: &Reference, total_wrong: &mut u64, moved: &mut Moved) -> Result<(), Fatal> {
    let (encoded_stats, decoded_stats) = (Stats::default(), Stats::default());
    let stop = AtomicBool::new(false);
    let working = AtomicUsize::new(ENCODERS + DECODERS);
    let failed: Mutex<Option<Fatal>> = Mutex::new(None);
    let fail = |message: String| {
        let new = Fatal::driver(format!("{}: {message}", format.name()));
        let mut failed = failed.lock().unwrap();
        // The first failure is the cause of what follows, but an error counts for more than a shortage of memory.
        if failed.as_ref().is_none_or(|known| known.reason.is_some() && new.reason.is_none()) {
            *failed = Some(new);
        }
        stop.store(true, Relaxed);
    };

    std::thread::scope(|scope| {
        for session_slot in 0..ENCODERS {
            let (stop, fail, stats, working) = (&stop, &fail, &encoded_stats, &working);
            scope.spawn(move || {
                let _leaving = Leaving(working);
                let work = || -> Result<(), String> {
                    shared.gpu.use_on_this_thread()?;
                    while !stop.load(Relaxed) {
                        // The wait for the turn can be long. A thread whose turn comes after this part of the test
                        // has ended starts no session, which would be closed again without a frame.
                        let turn = Starting::begin();
                        if stop.load(Relaxed) {
                            break;
                        }
                        let mut encoder = Encoder::open(shared, format, turn)?;
                        for pass in 0..LOOPS_PER_SESSION {
                            if stop.load(Relaxed) {
                                break;
                            }
                            encoder.encode_loop(|frame, bytes| {
                                if hash_bytes(bytes) != reference.encoder_hashes[pass][frame] {
                                    stats.wrong_frame(json!({"part": "encoder", "format": format.name(), "session": session_slot, "pass": pass, "frame": frame}));
                                }
                                stats.frames.fetch_add(1, Relaxed);
                            })?;
                        }
                    }
                    Ok(())
                };
                if let Err(message) = work() {
                    fail(message);
                }
            });
        }
        for _ in 0..DECODERS {
            let (stop, fail, stats, working) = (&stop, &fail, &decoded_stats, &working);
            scope.spawn(move || {
                let _leaving = Leaving(working);
                let work = || -> Result<(), String> {
                    shared.gpu.use_on_this_thread()?;
                    let decoder = Decoder::new(shared, format, Seen::Compared(&reference.decoder_hashes, stats))?;
                    while !stop.load(Relaxed) {
                        decoder.feed(&reference.encoded)?;
                    }
                    Ok(())
                };
                if let Err(message) = work() {
                    fail(message);
                }
            });
        }

        // This thread reports once a second.
        let start = Instant::now();
        let (mut last, mut last_encoded, mut last_decoded, mut reported_wrong, mut reported_stuck) = (Instant::now(), 0u64, 0u64, 0u64, false);
        let mut report = || report_wrong_frames(format, &encoded_stats, &decoded_stats, &mut reported_wrong, total_wrong);
        let mut turn = Instant::now();
        while !stop.load(Relaxed) && start.elapsed().as_secs_f64() < FORMAT_SECS && !stop_requested() {
            std::thread::sleep(Duration::from_millis(100));
            mind_a_pause(&mut turn);
            // Wrong frames are reported before `stuck`, after which the engine reads nothing more from this process.
            let secs = last.elapsed().as_secs_f64();
            let errors = if secs >= 1.0 || start_waiting() > Duration::from_secs(STUCK_SECS) { report() } else { 0 };
            if report_if_stuck(&mut reported_stuck) || secs < 1.0 {
                continue;
            }
            let (encoded, decoded) = (encoded_stats.frames.load(Relaxed), decoded_stats.frames.load(Relaxed));
            if encoded > last_encoded {
                moved.encoders = Instant::now();
            }
            if decoded > last_decoded {
                moved.decoders = Instant::now();
            }
            if moved.encoders.elapsed().as_secs_f64() < SILENT_AFTER_SECS && moved.decoders.elapsed().as_secs_f64() < SILENT_AFTER_SECS {
                emit(json!({"type": "progress", "speed": (encoded - last_encoded) as f64 / secs, "decode_fps": (decoded - last_decoded) as f64 / secs, "format": format.name(), "errors": errors}));
            }
            (last, last_encoded, last_decoded) = (Instant::now(), encoded, decoded);
        }
        stop.store(true, Relaxed);
        // The threads end after their current pass, and what they find in it counts. A thread that waits in a session
        // start may never end. After a driver error that can happen to any of them.
        let stopped = Instant::now();
        while working.load(Relaxed) > 0 {
            std::thread::sleep(Duration::from_millis(50));
            mind_a_pause(&mut turn);
            let is_error = failed.lock().unwrap().as_ref().is_some_and(|f| f.reason.is_none());
            if is_error && stopped.elapsed() > AFTER_AN_ERROR {
                report();
                leave(Err(failed.lock().unwrap().take().expect("it was there")));
            }
            if stop_requested() && start_waiting() > START_AT_THE_STOP {
                report();
                leave(failed.lock().unwrap().take().map_or(Ok(()), Err));
            }
            if start_waiting() > Duration::from_secs(STUCK_SECS) {
                report();
                report_if_stuck(&mut reported_stuck);
            }
        }
        // Wrong frames often come just before a driver error. They are reported first, since they say more about the
        // cause.
        report();
    });

    failed.into_inner().unwrap().map_or(Ok(()), Err)
}

/// Lowers the count of running threads when a thread ends, also after a panic.
struct Leaving<'a>(&'a AtomicUsize);

impl Drop for Leaving<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

/// Emits an `error` message for wrong frames found since the last call. Returns how many there were in all.
fn report_wrong_frames(format: Format, encoded: &Stats, decoded: &Stats, reported: &mut u64, total: &mut u64) -> u64 {
    let (wrong_encoded, wrong_decoded) = (encoded.wrong.load(Relaxed), decoded.wrong.load(Relaxed));
    let new = wrong_encoded + wrong_decoded - *reported;
    if new == 0 {
        return *total;
    }
    *reported += new;
    *total += new;
    let mut details = std::mem::take(&mut *encoded.details.lock().unwrap());
    details.append(&mut decoded.details.lock().unwrap());
    emit(json!({"type": "error", "count": new, "details": details,
        "what": format!("{}: {wrong_encoded} wrong frames from the encoder and {wrong_decoded} wrong pictures from the decoder so far in this part", format.name())}));
    *total
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `agree` makes of recordings like these: how many were made, the right one, and the odd ones.
    fn agreed(recordings: &str) -> (usize, Option<(char, String)>) {
        let mut made = 0;
        let agreed = agree(|| {
            made += 1;
            Ok::<char, ()>(recordings.chars().nth(made - 1).unwrap())
        }).unwrap();
        (made, agreed.map(|agreed| (agreed.right, agreed.odd.into_iter().collect())))
    }

    #[test]
    fn what_most_recordings_agree_on_is_right_and_the_others_are_wrong() {
        assert_eq!(agreed("aaa"), (3, Some(('a', "".into()))));
        assert_eq!(agreed("abaaa"), (5, Some(('a', "b".into()))));
        assert_eq!(agreed("baaaa"), (5, Some(('a', "b".into()))));
        assert_eq!(agreed("abcaaa"), (6, Some(('a', "cb".into()))));
        // The same wrong output twice still loses against four that agree.
        assert_eq!(agreed("bbaaaa"), (6, Some(('a', "b".into()))));
        // Three and three, and too many kinds: nothing to compare against, and no more than six are made.
        assert_eq!(agreed("ababab"), (6, None));
        assert_eq!(agreed("abcd"), (4, None));
        assert_eq!(agreed("abcab"), (5, None));
    }

    #[test]
    fn a_card_without_av1_gets_the_other_two_formats() {
        let names = |formats: Vec<Format>| formats.into_iter().map(Format::name).collect::<Vec<_>>();
        let (all, other) = (Format::ALL.map(Format::encoder_guid), guid(1, 2, 3, [4; 8]));
        // An RTX 30 card's encoder lists HEVC and H.264, and none of AV1.
        let rtx_30 = [Format::H264.encoder_guid(), other, Format::Hevc.encoder_guid()];
        assert_eq!(names(offered(&rtx_30, "")), ["hevc", "h264"]);
        assert_eq!(names(offered(&all, "")), ["hevc", "av1", "h264"]);
        // The variable gives the same on a card that has all three.
        assert_eq!(names(offered(&all, "av1")), ["hevc", "h264"]);
        assert_eq!(names(offered(&all, "av1, hevc")), ["h264"]);
        assert!(offered(&all, "hevc,av1,h264").is_empty() && offered(&[other], "").is_empty());
    }

    /// A PC that sleeps while a session starts wakes with a start that began hours ago.
    #[test]
    fn time_in_which_the_process_was_held_up_does_not_count_against_a_session_start() {
        let two_seconds_ago = || Instant::now() - Duration::from_secs(2);
        let starting = Starting::begin();
        let began = STARTING_SINCE.load(Relaxed);
        std::thread::sleep(Duration::from_millis(5));
        // A turn of the usual length changes nothing.
        mind_a_pause(&mut Instant::now());
        assert_eq!(STARTING_SINCE.load(Relaxed), began);
        // After a long one, the start began later, at most now, and the next turn is measured from now.
        let mut last_turn = two_seconds_ago();
        mind_a_pause(&mut last_turn);
        let since = STARTING_SINCE.load(Relaxed);
        assert!(since > began && last_turn.elapsed() < HELD_UP, "the start has waited since {since} ms, and began at {began} ms");
        // Later by the length of the turn, that is, and not at the turn's end: this start has waited for half a
        // second longer than the turn of one second that follows.
        std::thread::sleep(HELD_UP + Duration::from_millis(500));
        mind_a_pause(&mut (Instant::now() - HELD_UP));
        let moved_by = STARTING_SINCE.load(Relaxed) - since;
        assert!((1_000..1_400).contains(&moved_by), "the start's beginning moved by {moved_by} ms for a turn of one second");
        assert_eq!(later_by(4_000, Duration::from_millis(1_500), 20_000), 5_500);
        assert_eq!(later_by(4_000, Duration::from_secs(60), 20_000), 20_000);
        // With no start in progress there is none afterwards either.
        drop(starting);
        mind_a_pause(&mut two_seconds_ago());
        assert_eq!(start_waiting(), Duration::ZERO);
    }

    /// The folder for the references lies where other users of the PC may be able to write.
    #[test]
    #[cfg(unix)]
    fn a_reference_is_saved_as_a_new_file_and_never_through_a_link() {
        let folder = std::env::temp_dir().join(format!("mogaki-reference-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let (other, path) = (folder.join("other.txt"), folder.join("hevc.bin"));
        std::fs::write(&other, "another file").unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        let reference = Reference { encoded: vec![vec![3; 5]; FRAMES], encoder_hashes: vec![[1; FRAMES]; LOOPS_PER_SESSION], decoder_hashes: vec![2; FRAMES] };
        reference.save(&path).unwrap();
        let saved = |path: &Path| !path.is_symlink() && Reference::load(path).is_some_and(|loaded| loaded.encoded == reference.encoded);
        let other_begins = String::from_utf8_lossy(&std::fs::read(&other).unwrap()).chars().take(12).collect::<String>();
        assert!(saved(&path) && other_begins == "another file", "the file that the link named begins {other_begins:?}");
        // A recording that is started again saves over its own file.
        reference.save(&path).unwrap();
        assert!(saved(&path));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}

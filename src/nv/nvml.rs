//! NVIDIA's sensor library (nvml.dll, libnvidia-ml.so.1).
//! Signatures and constants are as in the CUDA Toolkit's nvml.h. Only these facts are used (names, numbers and
//! types): nothing of the header's text or code is here.

use std::ffi::{c_char, c_void, CStr};

type Device = *mut c_void;

const CLOCK_SM: u32 = 1;
const CLOCK_MEM: u32 = 2;
const CLOCK_VIDEO: u32 = 3;
const TEMPERATURE_GPU: u32 = 0;
const FIELD_POWER_INSTANT: u32 = 186;
/// The reasons for a lowered clock that are limits: the power cap in software and in hardware (0x4, 0x80), the
/// temperature in software and in hardware (0x20, 0x40), and the hardware's slowdown for any of these (0x8).
const HELD: u64 = 0x4 | 0x8 | 0x20 | 0x40 | 0x80;
/// NVML_DEVICE_ARCH_BLACKWELL: the generation of the RTX 50 cards. Ampere (RTX 30) is 7 and Ada (RTX 40) is 8.
pub const ARCHITECTURE_BLACKWELL: u32 = 10;

/// nvmlMemory_t, in bytes.
#[repr(C)]
#[derive(Default)]
struct MemoryInfo {
    total: u64,
    free: u64,
    used: u64,
}

/// The card's memory in MiB: all of it, and what all programs together use of it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Memory {
    pub total_mib: u64,
    pub used_mib: u64,
}

/// nvmlFieldValue_t
#[repr(C)]
struct FieldValue {
    field_id: u32,
    scope_id: u32,
    timestamp: i64,
    latency_usec: i64,
    value_type: u32,
    nvml_return: u32,
    value: u64, // a union whose largest members are 8 bytes; the power reading is its low 32 bits
}

dynlib! {
    struct Api {
        nvmlInit = "nvmlInit_v2": fn() -> u32;
        nvmlDeviceGetHandleByIndex = "nvmlDeviceGetHandleByIndex_v2": fn(u32, *mut Device) -> u32;
        nvmlDeviceGetName = "nvmlDeviceGetName": fn(Device, *mut c_char, u32) -> u32;
        nvmlSystemGetDriverVersion = "nvmlSystemGetDriverVersion": fn(*mut c_char, u32) -> u32;
        nvmlDeviceGetClockInfo = "nvmlDeviceGetClockInfo": fn(Device, u32, *mut u32) -> u32;
        nvmlDeviceGetTemperature = "nvmlDeviceGetTemperature": fn(Device, u32, *mut u32) -> u32;
        nvmlDeviceGetPowerUsage = "nvmlDeviceGetPowerUsage": fn(Device, *mut u32) -> u32;
        nvmlDeviceGetFieldValues = "nvmlDeviceGetFieldValues": fn(Device, i32, *mut FieldValue) -> u32;
        nvmlDeviceGetCurrentClocksEventReasons = "nvmlDeviceGetCurrentClocksEventReasons": fn(Device, *mut u64) -> u32;
        nvmlDeviceGetPerformanceState = "nvmlDeviceGetPerformanceState": fn(Device, *mut u32) -> u32;
        nvmlDeviceGetMemoryInfo = "nvmlDeviceGetMemoryInfo": fn(Device, *mut MemoryInfo) -> u32;
    }
}

dynlib! {
    /// A call that some drivers lack. The other sensors work without it.
    struct NewerApi {
        nvmlDeviceGetArchitecture = "nvmlDeviceGetArchitecture": fn(Device, *mut u32) -> u32;
    }
}

/// One reading of the card's sensors. A value that the driver didn't give is None and not 0: a lost card answers
/// every call with an error.
#[derive(Clone, Copy, Default)]
pub struct Sample {
    pub temp_c: Option<u32>,
    pub watts: Option<f64>,
    pub core_mhz: Option<u32>,
    pub mem_mhz: Option<u32>,
    pub video_mhz: Option<u32>,
    /// Why the card is limiting itself, as NVIDIA's bit flags (0 = it isn't).
    pub limit: Option<u64>,
    /// The card's performance state, 0 being the highest.
    pub pstate: Option<u32>,
    /// The card's memory in use by all programs, in MiB.
    pub memory_used_mib: Option<u64>,
}

pub struct Sensors {
    api: &'static Api,
    newer: Option<&'static NewerApi>,
    device: Device,
}

impl Sensors {
    /// Opens the first NVIDIA card.
    pub fn open() -> Result<Sensors, String> {
        let api = Api::load(crate::os::NVML)?;
        let mut device = std::ptr::null_mut();
        unsafe {
            let r = (api.nvmlInit)();
            if r != 0 {
                return Err(format!("nvmlInit failed ({r})"));
            }
            let r = (api.nvmlDeviceGetHandleByIndex)(0, &mut device);
            if r != 0 {
                return Err(format!("no NVIDIA card found ({r})"));
            }
        }
        Ok(Sensors { api, newer: NewerApi::load(crate::os::NVML).ok(), device })
    }

    pub fn gpu_name(&self) -> String {
        let mut buf = [0 as c_char; 96];
        unsafe {
            if (self.api.nvmlDeviceGetName)(self.device, buf.as_mut_ptr(), buf.len() as u32) != 0 {
                return crate::text::NOT_KNOWN.into();
            }
            CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
        }
    }

    pub fn driver_version(&self) -> String {
        let mut buf = [0 as c_char; 80];
        unsafe {
            if (self.api.nvmlSystemGetDriverVersion)(buf.as_mut_ptr(), buf.len() as u32) != 0 {
                return crate::text::NOT_KNOWN.into();
            }
            CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
        }
    }

    /// The card's generation by NVML's number for it (`ARCHITECTURE_BLACKWELL`). None if the driver doesn't give it.
    pub fn architecture(&self) -> Option<u32> {
        let mut architecture = 0u32;
        let said = unsafe { (self.newer?.nvmlDeviceGetArchitecture)(self.device, &mut architecture) } == 0;
        said.then_some(architecture)
    }

    /// The card's memory. None if the driver doesn't give it, or reports more in use than the card has, which can
    /// happen when programs ask for more memory than there is.
    pub fn memory(&self) -> Option<Memory> {
        let mut info = MemoryInfo::default();
        let said = unsafe { (self.api.nvmlDeviceGetMemoryInfo)(self.device, &mut info) } == 0;
        (said && info.total > 0 && info.used <= info.total).then_some(Memory { total_mib: info.total >> 20, used_mib: info.used >> 20 })
    }

    pub fn core_mhz(&self) -> Option<u32> {
        self.clock(CLOCK_SM)
    }

    /// Whether the driver says that the card's power or temperature limit holds its clocks down.
    pub fn held(&self) -> bool {
        self.limit().is_some_and(|reasons| reasons & HELD != 0)
    }

    /// Why the card is limiting itself, as NVIDIA's bit flags.
    fn limit(&self) -> Option<u64> {
        said(|reasons| unsafe { (self.api.nvmlDeviceGetCurrentClocksEventReasons)(self.device, reasons) })
    }

    fn clock(&self, which: u32) -> Option<u32> {
        said(|mhz| unsafe { (self.api.nvmlDeviceGetClockInfo)(self.device, which, mhz) })
    }

    pub fn read(&self) -> Sample {
        // The instant reading follows the load faster than the averaged one. Not every driver has it.
        let instant = || unsafe {
            let mut field: FieldValue = std::mem::zeroed();
            field.field_id = FIELD_POWER_INSTANT;
            ((self.api.nvmlDeviceGetFieldValues)(self.device, 1, &mut field) == 0 && field.nvml_return == 0).then_some(field.value as u32)
        };
        let milliwatts = instant().or_else(|| said(|mw| unsafe { (self.api.nvmlDeviceGetPowerUsage)(self.device, mw) }));
        Sample {
            temp_c: said(|degrees| unsafe { (self.api.nvmlDeviceGetTemperature)(self.device, TEMPERATURE_GPU, degrees) }),
            watts: milliwatts.map(|mw| mw as f64 / 1000.0),
            core_mhz: self.clock(CLOCK_SM),
            mem_mhz: self.clock(CLOCK_MEM),
            video_mhz: self.clock(CLOCK_VIDEO),
            limit: self.limit(),
            pstate: said(|state| unsafe { (self.api.nvmlDeviceGetPerformanceState)(self.device, state) }).filter(|&state| state <= 15),
            memory_used_mib: self.memory().map(|memory| memory.used_mib),
        }
    }
}

/// The value that a call wrote, or None if the call failed.
fn said<T: Default>(call: impl FnOnce(*mut T) -> u32) -> Option<T> {
    let mut value = T::default();
    (call(&mut value) == 0).then_some(value)
}

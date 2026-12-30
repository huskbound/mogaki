//! The Windows driver's own library, nvapi64.dll, for the XBAR and SYS clocks.
//!
//! The library exports one function, which returns the function for an id.
//!
//! - NvAPI_Initialize, NvAPI_Unload, NvAPI_GetErrorMessage and NvAPI_EnumPhysicalGPUs: their ids are from NVIDIA's
//!   `nvapi_interface.h`, their types from `nvapi_lite_common.h` (github.com/NVIDIA/nvapi, MIT).
//! - The call that measures a clock: its id and its request are as three open projects have them, and they agree on
//!   those: SHANAjam/rtx5090-xbar-control (`src/xbar5090/clk_domains.py`, MIT), POEG1726/nvtune
//!   (`src/win/real_backend.cpp`, `docs/interfaces.md` 7.4, GPL-3.0) and aufkrawall/green-curve
//!   (`source/gpu_backend_xbar.h`, MIT). All call it read-only. Only the facts are used: no code of theirs is here.
//!
//! A number says which clock is meant. On RTX 50 cards 1 is XBAR and 2 is SYS.
//!
//! The call needs no administrator rights. It can take some tens of milliseconds, and takes longest on an idle card.

use std::ffi::{c_char, c_void, CStr};

type Status = i32;
type Gpu = *mut c_void;
type Query = unsafe extern "C" fn(u32) -> *const c_void;

const INITIALIZE: u32 = 0x0150_E828;
const UNLOAD: u32 = 0xD22B_DD7E;
const GET_ERROR_MESSAGE: u32 = 0x6C2D_048C;
const ENUM_PHYSICAL_GPUS: u32 = 0xE5AC_921F;
/// The call that measures a clock.
const MEASURE_CLOCK: u32 = 0x527F_C458;

/// NVAPI_MAX_PHYSICAL_GPUS
const MAX_GPUS: usize = 64;

/// MAKE_NVAPI_VERSION: the structure's size, and its version above that.
const fn version_word(size: usize, version: u32) -> u32 {
    size as u32 | version << 16
}

/// A clock that the call measures.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Measured {
    Xbar,
    Sys,
}

impl Measured {
    /// The number that asks for this clock.
    fn number(self) -> u32 {
        match self {
            Measured::Xbar => 1,
            Measured::Sys => 2,
        }
    }
}

/// The measuring call's argument: the version word (version 1 of 12 bytes), the clock's number, and a word for the
/// answer in kHz. The rest is spare space, all zero.
fn measure_request(clock: Measured) -> [u32; 16] {
    let mut words = [0; 16];
    words[0] = version_word(12, 1);
    words[1] = clock.number();
    words
}

pub struct NvApi {
    query: Query,
    gpu: Gpu,
    /// How many NVIDIA cards the library lists. The first one is read.
    pub cards: u32,
    measure: Option<unsafe extern "C" fn(Gpu, *mut u32) -> Status>,
}

/// The library's function with this id, if it has one. `F` must be that function's type.
unsafe fn function<F: Copy>(query: Query, id: u32) -> Option<F> {
    assert_eq!(std::mem::size_of::<F>(), std::mem::size_of::<*const c_void>());
    let pointer = query(id);
    (!pointer.is_null()).then(|| std::mem::transmute_copy(&pointer))
}

/// A status with the library's text for it.
fn describe(query: Query, status: Status) -> String {
    let mut text = [0 as c_char; 64]; // NvAPI_ShortString
    unsafe {
        let message: Option<unsafe extern "C" fn(Status, *mut c_char) -> Status> = function(query, GET_ERROR_MESSAGE);
        match message {
            Some(message) if message(status, text.as_mut_ptr()) == 0 => {
                text[63] = 0;
                format!("status {status}, {}", CStr::from_ptr(text.as_ptr()).to_string_lossy())
            }
            _ => format!("status {status}"),
        }
    }
}

impl NvApi {
    /// Loads the library and takes the first NVIDIA card it lists.
    pub fn open() -> Result<NvApi, String> {
        let lib = crate::os::open_library(&["nvapi64.dll"])?;
        unsafe {
            let query = *lib.get::<Query>(b"nvapi_QueryInterface\0").map_err(|e| format!("nvapi64.dll has no nvapi_QueryInterface: {e}"))?;
            let initialize: unsafe extern "C" fn() -> Status = function(query, INITIALIZE).ok_or("nvapi64.dll has no NvAPI_Initialize")?;
            let status = initialize();
            if status != 0 {
                return Err(format!("NvAPI_Initialize failed: {}", describe(query, status)));
            }
            // From here on, dropping this unloads the library.
            let mut api = NvApi { query, gpu: std::ptr::null_mut(), cards: 0, measure: function(query, MEASURE_CLOCK) };
            let list: unsafe extern "C" fn(*mut Gpu, *mut u32) -> Status = function(query, ENUM_PHYSICAL_GPUS).ok_or("nvapi64.dll has no NvAPI_EnumPhysicalGPUs")?;
            let mut gpus = [std::ptr::null_mut(); MAX_GPUS];
            let status = list(gpus.as_mut_ptr(), &mut api.cards);
            if status != 0 {
                return Err(format!("NvAPI_EnumPhysicalGPUs failed: {}", describe(query, status)));
            }
            if api.cards == 0 || gpus[0].is_null() {
                return Err("nvapi64.dll lists no NVIDIA card".into());
            }
            api.gpu = gpus[0];
            Ok(api)
        }
    }

    /// One clock as the card measures it, in kHz.
    pub fn measure(&self, clock: Measured) -> Result<u32, String> {
        let call = self.measure.ok_or("this driver doesn't have the call")?;
        let mut words = measure_request(clock);
        let status = unsafe { call(self.gpu, words.as_mut_ptr()) };
        if status == 0 {
            Ok(words[2])
        } else {
            Err(describe(self.query, status))
        }
    }
}

impl Drop for NvApi {
    /// NvAPI_Unload, which the library asks for after NvAPI_Initialize.
    fn drop(&mut self) {
        unsafe {
            let unload: Option<unsafe extern "C" fn() -> Status> = function(self.query, UNLOAD);
            if let Some(unload) = unload {
                unload();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_is_the_version_word_and_the_clocks_number() {
        assert_eq!(measure_request(Measured::Xbar)[..3], [0x0001_000C, 1, 0]);
        assert_eq!(measure_request(Measured::Sys)[..3], [0x0001_000C, 2, 0]);
        assert!(measure_request(Measured::Sys)[3..].iter().all(|word| *word == 0));
    }
}

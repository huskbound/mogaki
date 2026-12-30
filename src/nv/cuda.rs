//! The part of CUDA that ships with the NVIDIA driver (nvcuda.dll, libcuda.so.1). Users need no CUDA toolkit.
//! Signatures are as in the CUDA Toolkit's cuda.h, under the names that the library exports. Most are also in
//! `third_party/ffnvcodec/dynlink_cuda.h`. Only these facts are used (names, numbers and types): nothing of a
//! header's text or code is here.

use std::ffi::{c_char, c_void, CStr, CString};

pub type Ctx = *mut c_void;
pub type Module = *mut c_void;
pub type Function = *mut c_void;
/// A function of the GPU code, with its name for error messages.
#[derive(Clone, Copy)]
pub struct Kernel {
    pub handle: Function,
    pub name: &'static str,
}
pub type Stream = *mut c_void;
/// An address in the card's memory.
pub type DevPtr = u64;

/// CUDA_ERROR_OUT_OF_MEMORY
pub const OUT_OF_MEMORY: i32 = 2;
// CUdevice_attribute
pub const ATTR_SM_COUNT: i32 = 16;
pub const ATTR_L2_CACHE_BYTES: i32 = 38;
pub const ATTR_CAPABILITY_MAJOR: i32 = 75;
pub const ATTR_CAPABILITY_MINOR: i32 = 76;
// CUfunction_attribute
pub const FUNC_MAX_DYNAMIC_SHARED_BYTES: i32 = 8;

dynlib! {
    pub struct Api {
        cuInit = "cuInit": fn(u32) -> i32;
        cuDeviceGet = "cuDeviceGet": fn(*mut i32, i32) -> i32;
        cuDeviceGetName = "cuDeviceGetName": fn(*mut c_char, i32, i32) -> i32;
        cuDeviceGetAttribute = "cuDeviceGetAttribute": fn(*mut i32, i32, i32) -> i32;
        cuDevicePrimaryCtxRetain = "cuDevicePrimaryCtxRetain": fn(*mut Ctx, i32) -> i32;
        cuCtxSetCurrent = "cuCtxSetCurrent": fn(Ctx) -> i32;
        cuCtxSynchronize = "cuCtxSynchronize": fn() -> i32;
        cuModuleLoadData = "cuModuleLoadData": fn(*mut Module, *const c_void) -> i32;
        cuModuleGetFunction = "cuModuleGetFunction": fn(*mut Function, Module, *const c_char) -> i32;
        cuFuncSetAttribute = "cuFuncSetAttribute": fn(Function, i32, i32) -> i32;
        cuMemAlloc = "cuMemAlloc_v2": fn(*mut DevPtr, usize) -> i32;
        cuMemAllocPitch = "cuMemAllocPitch_v2": fn(*mut DevPtr, *mut usize, usize, usize, u32) -> i32;
        cuMemFree = "cuMemFree_v2": fn(DevPtr) -> i32;
        cuMemAllocHost = "cuMemAllocHost_v2": fn(*mut *mut c_void, usize) -> i32;
        cuMemFreeHost = "cuMemFreeHost": fn(*mut c_void) -> i32;
        cuMemcpyDtoH = "cuMemcpyDtoH_v2": fn(*mut c_void, DevPtr, usize) -> i32;
        cuMemcpyHtoD = "cuMemcpyHtoD_v2": fn(DevPtr, *const c_void, usize) -> i32;
        cuMemcpyDtoHAsync = "cuMemcpyDtoHAsync_v2": fn(*mut c_void, DevPtr, usize, Stream) -> i32;
        cuMemsetD8 = "cuMemsetD8_v2": fn(DevPtr, u8, usize) -> i32;
        cuMemsetD8Async = "cuMemsetD8Async": fn(DevPtr, u8, usize, Stream) -> i32;
        cuLaunchKernel = "cuLaunchKernel": fn(Function, u32, u32, u32, u32, u32, u32, u32, Stream, *mut *mut c_void, *mut *mut c_void) -> i32;
        cuStreamCreate = "cuStreamCreate": fn(*mut Stream, u32) -> i32;
        cuStreamSynchronize = "cuStreamSynchronize": fn(Stream) -> i32;
        cuStreamDestroy = "cuStreamDestroy_v2": fn(Stream) -> i32;
        cuGetErrorName = "cuGetErrorName": fn(i32, *mut *const c_char) -> i32;
    }
}

/// CUDA, and the first card it has. Nothing is set up on the card yet.
fn first_card() -> Result<(&'static Api, i32), String> {
    let api = Api::load(crate::os::CUDA)?;
    let mut device = 0;
    unsafe {
        check(api, (api.cuInit)(0), "cuInit")?;
        check(api, (api.cuDeviceGet)(&mut device, 0), "cuDeviceGet")?;
    }
    Ok((api, device))
}

/// Whether CUDA finds no card here. Uses none of a card's memory.
pub fn finds_no_card() -> bool {
    first_card().is_err_and(|e| means_no_card(&e))
}

/// Whether CUDA couldn't open a card because there is none: it reports that, or isn't installed.
pub fn means_no_card(error: &str) -> bool {
    ["couldn't load", "CUDA_ERROR_NO_DEVICE"].iter().any(|sign| error.contains(sign))
}

/// The first NVIDIA card, with its CUDA context made current on the calling thread.
#[derive(Clone, Copy)]
pub struct Gpu {
    pub api: &'static Api,
    pub device: i32,
    pub ctx: Ctx,
}
// The context may be used from any thread that calls `use_on_this_thread` first.
unsafe impl Send for Gpu {}
unsafe impl Sync for Gpu {}

/// Builds the argument list for `Gpu::launch`: one pointer per kernel argument.
/// Each argument must be a local variable of exactly the type the kernel declares, and must outlive the launch.
macro_rules! kernel_args {
    ($($arg:ident),* $(,)?) => { [$( std::ptr::addr_of!($arg) as *mut std::ffi::c_void ),*] };
}
pub(crate) use kernel_args;

impl Gpu {
    pub fn open() -> Result<Gpu, String> {
        let (api, device) = first_card()?;
        let mut ctx = std::ptr::null_mut();
        check(api, unsafe { (api.cuDevicePrimaryCtxRetain)(&mut ctx, device) }, "cuDevicePrimaryCtxRetain")?;
        let gpu = Gpu { api, device, ctx };
        gpu.use_on_this_thread()?;
        Ok(gpu)
    }

    pub fn ck(&self, code: i32, what: &str) -> Result<(), String> {
        check(self.api, code, what)
    }

    /// Every thread that uses the card must call this once.
    pub fn use_on_this_thread(&self) -> Result<(), String> {
        self.ck(unsafe { (self.api.cuCtxSetCurrent)(self.ctx) }, "cuCtxSetCurrent")
    }

    pub fn name(&self) -> String {
        let mut buf = [0 as c_char; 128];
        unsafe {
            if (self.api.cuDeviceGetName)(buf.as_mut_ptr(), buf.len() as i32, self.device) != 0 {
                return "unknown card".into();
            }
            CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
        }
    }

    pub fn attribute(&self, attribute: i32) -> Result<i32, String> {
        let mut value = 0;
        self.ck(unsafe { (self.api.cuDeviceGetAttribute)(&mut value, attribute, self.device) }, "cuDeviceGetAttribute")?;
        Ok(value)
    }

    /// The card's compute capability, such as (12, 0) for 12.0. A part that the driver doesn't give is 0.
    pub fn capability(&self) -> (i32, i32) {
        (self.attribute(ATTR_CAPABILITY_MAJOR).unwrap_or(0), self.attribute(ATTR_CAPABILITY_MINOR).unwrap_or(0))
    }

    /// Loads compiled GPU code (a file made by gpu/build.sh).
    pub fn load_module(&self, image: &[u8]) -> Result<Module, String> {
        let mut module = std::ptr::null_mut();
        self.ck(unsafe { (self.api.cuModuleLoadData)(&mut module, image.as_ptr() as *const c_void) }, "cuModuleLoadData")?;
        Ok(module)
    }

    pub fn kernel(&self, module: Module, name: &'static str) -> Result<Kernel, String> {
        let c_name = CString::new(name).unwrap();
        let mut handle = std::ptr::null_mut();
        self.ck(unsafe { (self.api.cuModuleGetFunction)(&mut handle, module, c_name.as_ptr()) }, name)?;
        Ok(Kernel { handle, name })
    }

    pub fn alloc(&self, bytes: usize) -> Result<DevPtr, String> {
        let mut p = 0;
        self.ck(unsafe { (self.api.cuMemAlloc)(&mut p, bytes) }, "cuMemAlloc")?;
        Ok(p)
    }

    pub fn zero(&self, p: DevPtr, bytes: usize) -> Result<(), String> {
        self.ck(unsafe { (self.api.cuMemsetD8)(p, 0, bytes) }, "cuMemsetD8")
    }

    /// Copies from the card into `out`. `T` must be plain data.
    pub fn read<T: Copy>(&self, p: DevPtr, out: &mut [T]) -> Result<(), String> {
        let bytes = std::mem::size_of_val(out);
        self.ck(unsafe { (self.api.cuMemcpyDtoH)(out.as_mut_ptr() as *mut c_void, p, bytes) }, "cuMemcpyDtoH")
    }

    /// Copies `data` onto the card. `T` must be plain data.
    pub fn write<T: Copy>(&self, p: DevPtr, data: &[T]) -> Result<(), String> {
        let bytes = std::mem::size_of_val(data);
        self.ck(unsafe { (self.api.cuMemcpyHtoD)(p, data.as_ptr() as *const c_void, bytes) }, "cuMemcpyHtoD")
    }

    /// Starts a kernel. `args` comes from `kernel_args!`.
    pub fn launch(&self, kernel: Kernel, grid: (u32, u32), block: (u32, u32), shared_bytes: u32, stream: Stream, args: &mut [*mut c_void]) -> Result<(), String> {
        let code = unsafe { (self.api.cuLaunchKernel)(kernel.handle, grid.0, grid.1, 1, block.0, block.1, 1, shared_bytes, stream, args.as_mut_ptr(), std::ptr::null_mut()) };
        self.ck(code, &format!("starting GPU code '{}'", kernel.name))
    }

    /// Waits for everything started on this thread's context. Errors from the kernels show up here.
    pub fn sync(&self) -> Result<(), String> {
        self.ck(unsafe { (self.api.cuCtxSynchronize)() }, "cuCtxSynchronize")
    }
}

fn check(api: &Api, code: i32, what: &str) -> Result<(), String> {
    if code == 0 {
        return Ok(());
    }
    let mut name: *const c_char = std::ptr::null();
    unsafe {
        (api.cuGetErrorName)(code, &mut name);
        let name = if name.is_null() { "unknown error".into() } else { CStr::from_ptr(name).to_string_lossy() };
        Err(format!("{what}: {name} ({code})"))
    }
}

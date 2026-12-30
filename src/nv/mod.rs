//! NVIDIA's libraries, loaded from the installed driver when the program runs. They run the loads and read the
//! sensors. Only 64-bit builds are supported: there the calling convention is the same for all of these libraries.

/// Declares a table of functions and how to load it from a library.
macro_rules! dynlib {
    ($(#[$meta:meta])* $vis:vis struct $name:ident { $( $field:ident = $symbol:literal : fn($($arg:ty),*) -> $ret:ty; )* }) => {
        $(#[$meta])*
        #[allow(non_snake_case)]
        $vis struct $name { $( pub $field: unsafe extern "C" fn($($arg),*) -> $ret, )* }
        impl $name {
            /// Loads the library and looks up every function. The table lives until the program ends.
            pub fn load(names: &[&str]) -> Result<&'static $name, String> {
                let lib = crate::os::open_library(names)?;
                unsafe {
                    Ok(Box::leak(Box::new($name { $(
                        $field: *lib.get::<unsafe extern "C" fn($($arg),*) -> $ret>(concat!($symbol, "\0").as_bytes())
                            .map_err(|e| format!("{} has no {}: {e}", names[0], $symbol))?,
                    )* })))
                }
            }
        }
    };
}

pub(crate) use dynlib;

pub mod cuda;
pub mod nvapi;
pub mod nvml;
pub mod video_sys;

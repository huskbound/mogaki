//! Everything that differs between Windows and Linux lives here.

use std::sync::atomic::{AtomicBool, Ordering};

/// Set when the user asks to stop (Ctrl+C, or closing the window on Windows).
pub static INTERRUPTED: AtomicBool = AtomicBool::new(false);

pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

/// Set when the system is about to end this program, because its terminal is being closed or the user is signing
/// out.
static ABOUT_TO_BE_ENDED: AtomicBool = AtomicBool::new(false);

/// Whether only a few seconds are left to finish the run file.
pub fn about_to_be_ended() -> bool {
    ABOUT_TO_BE_ENDED.load(Ordering::Relaxed)
}

/// What Ctrl+C does to a test that was started from the command line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CtrlC {
    /// The test stops and gives its result.
    Stops,
    /// The shell ends the program by force. The run has no result and counts as one that didn't finish.
    EndsTheProgram,
    /// It doesn't reach the program.
    DoesNothing,
}

/// What Ctrl+C does on Windows. It depends on the program that started this one, and on whether the output goes to
/// the console or into a pipe or a file. PowerShell doesn't wait for a GUI program unless its output is piped, and at
/// its prompt Ctrl+C is an ordinary key. With `| Out-Host` it waits, and at Ctrl+C it ends every program of the pipe
/// at once.
#[cfg(any(windows, test))]
fn ctrl_c_in(started_by: Option<&str>, prints_to_the_console: bool) -> CtrlC {
    let in_powershell = started_by.is_some_and(|name| ["powershell.exe", "pwsh.exe"].contains(&name.to_lowercase().as_str()));
    match (in_powershell, prints_to_the_console) {
        (false, _) => CtrlC::Stops,
        (true, true) => CtrlC::DoesNothing,
        (true, false) => CtrlC::EndsTheProgram,
    }
}

/// The room that the screen has for a window.
#[derive(Clone, Copy, Debug)]
pub struct Room {
    /// Where the window's upper left corner goes, in the screen's own pixels.
    pub x: i32,
    pub y: i32,
    /// How high the window's content can be, in pixels at a scale of 1.
    pub height: f32,
}

pub struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl LocalTime {
    /// "2026-01-31 12:34:56"
    pub fn written(&self) -> String {
        format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", self.year, self.month, self.day, self.hour, self.minute, self.second)
    }

    /// "20260131_123456", for the name of a file.
    pub fn in_a_name(&self) -> String {
        format!("{:04}{:02}{:02}_{:02}{:02}{:02}", self.year, self.month, self.day, self.hour, self.minute, self.second)
    }
}

/// One entry of the Windows event log.
#[derive(Clone, PartialEq, Debug)]
pub struct DriverEvent {
    /// Who logged it, for example nvlddmkm, NVIDIA's driver.
    pub source: String,
    pub id: u32,
    /// As Windows writes it, in UTC.
    pub time: String,
    /// The strings that came with the event, unchanged.
    pub text: String,
}

/// Picks the source, number, time and strings out of an event as Windows renders it in XML.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn read_event_xml(xml: &str) -> Option<DriverEvent> {
    let between = |text: &str, start: &str, end: &str| -> Option<String> {
        let from = text.find(start)? + start.len();
        Some(text[from..from + text[from..].find(end)?].to_string())
    };
    // An attribute may be quoted either way.
    let attribute = |tag: &str, name: &str| -> Option<String> {
        let inside = between(xml, &format!("<{tag} "), ">")?;
        between(&inside, &format!("{name}='"), "'").or_else(|| between(&inside, &format!("{name}=\""), "\""))
    };
    let unescape = |text: &str| text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&");
    let id_tag = between(xml, "<EventID", "</EventID>")?;
    let id = id_tag[id_tag.find('>')? + 1..].trim().parse().ok()?;
    let mut strings = Vec::new();
    let mut rest = xml;
    while let Some(at) = rest.find("<Data") {
        rest = &rest[at + 5..];
        let Some(open_end) = rest.find('>') else { break };
        if rest[..open_end].ends_with('/') {
            continue; // an empty <Data/>
        }
        let Some(close) = rest.find("</Data>") else { break };
        let string = unescape(rest[open_end + 1..close].trim());
        if !string.is_empty() {
            strings.push(string);
        }
        rest = &rest[close..];
    }
    Some(DriverEvent { source: attribute("Provider", "Name")?, id, time: attribute("TimeCreated", "SystemTime").unwrap_or_default(), text: strings.join("; ") })
}

/// Opens the first of `names` that loads. The library stays loaded until the program ends.
pub fn open_library(names: &[&str]) -> Result<&'static libloading::Library, String> {
    let mut last = String::new();
    for name in names {
        match imp::open(name) {
            Ok(lib) => return Ok(Box::leak(Box::new(lib))),
            Err(e) => last = format!("{name}: {e}"),
        }
    }
    Err(format!("couldn't load {last}"))
}

pub use imp::{being_written, child_setup, create_run_file, ctrl_c, driver_events, ended_from_outside, is_running, keep_awake, local_time, open_folder, room_for_a_window, stop_watching, tie_children_to_me, use_the_callers_console, watch_for_interrupt, Writing, CUDA, NVDEC, NVENC, NVML, VULKAN};
#[cfg(windows)]
pub use imp::icon_sizes;

#[cfg(windows)]
mod imp {
    use super::*;
    use std::fs::File;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, BOOL, ERROR_ACCESS_DENIED, FALSE, GENERIC_READ, GENERIC_WRITE, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, RECT, STILL_ACTIVE, TRUE, WPARAM};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows_sys::Win32::System::Console::{AttachConsole, GetStdHandle, SetConsoleCtrlHandler, SetStdHandle, ATTACH_PARENT_PROCESS, CTRL_BREAK_EVENT, CTRL_C_EVENT, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    use windows_sys::Win32::System::EventLog::{EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryForwardDirection, EvtRender, EvtRenderEventXml};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
    use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetWindowsDirectoryW};
    use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, GetExitCodeProcess, OpenMutexW, OpenProcess, SetProcessShutdownParameters, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW, SystemParametersInfoW, SM_CXICON, SM_CXPADDEDBORDER, SM_CXSMICON, SM_CYCAPTION, SM_CYSIZEFRAME, SPI_GETWORKAREA, WM_ENDSESSION, WM_QUERYENDSESSION, WNDCLASSW,
    };

    /// Held while a run file is written. Windows releases it when the program ends for any reason.
    pub struct Writing(isize);

    impl Drop for Writing {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0 as _);
            }
        }
    }

    /// The name of the mark that a run file is being written: a named object of Windows. It works for files on any
    /// drive and doesn't block reading them. Every program of the same Windows session sees it. A program in another
    /// session, such as one started over SSH, takes the run for one that didn't finish. Two folders can have files of
    /// the same name, so the name has a hash of the path: it is limited in length and may not have a `\` in it.
    fn mark_of(path: &Path) -> Vec<u16> {
        // The names of such objects are case-sensitive, and file names aren't.
        let file = path.file_name().map(|name| name.to_string_lossy().to_lowercase()).unwrap_or_default();
        // The program that writes the file may have been given another form of the path.
        let folder = path.parent().map(|folder| if folder.as_os_str().is_empty() { Path::new(".") } else { folder }).unwrap_or(Path::new("."));
        let folder = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf()).to_string_lossy().to_lowercase();
        let folder = folder.bytes().fold(0xcbf29ce484222325u64, |hash, byte| (hash ^ byte as u64).wrapping_mul(0x100000001b3));
        format!("Local\\mogaki-writing-{folder:016x}-{file}").encode_utf16().chain([0]).collect()
    }

    /// Creates a run file and marks it as being written for as long as the mark is kept. The mark is made before
    /// the file. If it can't be made (None), the run is written without it.
    pub fn create_run_file(path: &Path) -> std::io::Result<(File, Option<Writing>)> {
        let mark = unsafe { CreateMutexW(std::ptr::null(), FALSE, mark_of(path).as_ptr()) };
        let writing = (!mark.is_null()).then(|| Writing(mark as isize));
        Ok((File::create_new(path)?, writing))
    }

    /// Whether a program is writing this run file right now.
    pub fn being_written(path: &Path) -> bool {
        const SYNCHRONIZE: u32 = 0x0010_0000;
        unsafe {
            let mark = OpenMutexW(SYNCHRONIZE, FALSE, mark_of(path).as_ptr());
            if mark.is_null() {
                // The mark exists, though this program may not open it.
                return GetLastError() == ERROR_ACCESS_DENIED;
            }
            CloseHandle(mark);
            true
        }
    }

    /// When the user signs out, Windows ends programs with a higher level first. This lets the engine finish its
    /// run while its loads are still running.
    const ENDED_FIRST: u32 = 0x300;
    const ENDED_AS_USUAL: u32 = 0x280;

    // These come with the graphics driver and sit in System32.
    pub const CUDA: &[&str] = &["nvcuda.dll"];
    pub const NVML: &[&str] = &["nvml.dll"];
    pub const NVENC: &[&str] = &["nvEncodeAPI64.dll"];
    pub const NVDEC: &[&str] = &["nvcuvid.dll"];
    pub const VULKAN: &[&str] = &["vulkan-1.dll"];

    pub fn open(name: &str) -> Result<libloading::Library, libloading::Error> {
        // Load from System32 only, never from the folder the exe was started in.
        const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;
        unsafe { libloading::os::windows::Library::load_with_flags(name, LOAD_LIBRARY_SEARCH_SYSTEM32).map(Into::into) }
    }

    /// Puts this process in a job that Windows ends when this process ends for any reason. Loads started
    /// afterwards join the job, so none can outlive the engine. If Windows refuses a step of it, the answer says
    /// which: a load that hangs could then run on after an engine that is ended by force.
    pub fn tie_children_to_me() -> Result<(), String> {
        static TIED: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
        TIED.get_or_init(|| unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(format!("CreateJobObjectW: error {}", GetLastError()));
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
            let refused = if SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const _, size) == 0 {
                Some(format!("SetInformationJobObject: error {}", GetLastError()))
            } else if AssignProcessToJobObject(job, GetCurrentProcess()) == 0 {
                Some(format!("AssignProcessToJobObject: error {}", GetLastError()))
            } else {
                None
            };
            match refused {
                Some(step) => {
                    CloseHandle(job);
                    Err(step)
                }
                // The job handle isn't closed here: Windows closes it when this process ends.
                None => Ok(()),
            }
        })
        .clone()
    }

    /// Called first thing in a load: Ctrl+C goes to the main program only, which then stops the loads.
    pub fn child_setup() {
        unsafe {
            SetConsoleCtrlHandler(None, TRUE);
            SetProcessShutdownParameters(ENDED_AS_USUAL, 0);
        }
    }

    /// Whether what the program prints goes to the console because it attached itself there.
    static PRINTS_TO_THE_CONSOLE: AtomicBool = AtomicBool::new(false);

    /// Windows gives a GUI program no console. Started from the command line of one, the program attaches itself to
    /// it, and prints there unless its output was sent to a file or another program. It attaches itself in that case
    /// too, because only then is it told of Ctrl+C and of the console being closed.
    ///
    /// It doesn't read the console's input: the shell doesn't wait for a GUI program and goes on reading what is
    /// typed.
    pub fn use_the_callers_console() {
        unsafe {
            let unset = |handle: HANDLE| handle.is_null() || handle == INVALID_HANDLE_VALUE;
            let all = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
            let given = all.map(|which| GetStdHandle(which));
            if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                return;
            }
            // Attaching can replace all three standard handles, even one that was sent to a file.
            for (which, handle) in all.into_iter().zip(given) {
                if !unset(handle) {
                    SetStdHandle(which, handle);
                }
            }
            for which in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                if unset(GetStdHandle(which)) {
                    let name: Vec<u16> = "CONOUT$".encode_utf16().chain([0]).collect();
                    let console = CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut());
                    if !unset(console) {
                        SetStdHandle(which, console);
                    }
                }
            }
            PRINTS_TO_THE_CONSOLE.store(unset(given[1]), Ordering::Relaxed);
        }
    }

    /// What Ctrl+C does to this program.
    pub fn ctrl_c() -> CtrlC {
        super::ctrl_c_in(started_by().as_deref(), PRINTS_TO_THE_CONSOLE.load(Ordering::Relaxed))
    }

    /// The file name of the program that started this one, if it is still running.
    fn started_by() -> Option<String> {
        let mut programs: Vec<(u32, u32, String)> = Vec::new();
        unsafe {
            let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if all == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut one: PROCESSENTRY32W = std::mem::zeroed();
            one.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(all, &mut one);
            while more != 0 {
                let name = &one.szExeFile[..one.szExeFile.iter().position(|c| *c == 0).unwrap_or(one.szExeFile.len())];
                programs.push((one.th32ProcessID, one.th32ParentProcessID, String::from_utf16_lossy(name)));
                more = Process32NextW(all, &mut one);
            }
            CloseHandle(all);
        }
        let parent = programs.iter().find(|(id, _, _)| *id == std::process::id())?.1;
        programs.into_iter().find(|(id, _, _)| *id == parent).map(|(_, _, name)| name)
    }

    /// Asks the running test to stop, and gives it time to stop its loads and finish the run file: Windows ends
    /// the program as soon as this returns, or after about five seconds.
    fn finish_before_the_end() {
        ABOUT_TO_BE_ENDED.store(true, Ordering::Relaxed);
        INTERRUPTED.store(true, Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(4500));
    }

    unsafe extern "system" fn on_ctrl(kind: u32) -> BOOL {
        if kind == CTRL_C_EVENT || kind == CTRL_BREAK_EVENT {
            INTERRUPTED.store(true, Ordering::Relaxed);
        } else {
            finish_before_the_end(); // the console is being closed
        }
        TRUE
    }

    unsafe extern "system" fn on_message(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match message {
            WM_QUERYENDSESSION => 1, // yes, the session may end
            WM_ENDSESSION if w != 0 => {
                finish_before_the_end();
                0
            }
            _ => DefWindowProcW(window, message, w, l),
        }
    }

    /// A window that is never shown. A program that uses Windows' window libraries is told that the user is signing
    /// out or the PC is shutting down only through a window, not through the console. That applies to this program
    /// even when it opens no window.
    fn listen_for_the_end_of_the_session() {
        std::thread::spawn(|| unsafe {
            let name: Vec<u16> = "mogaki-engine".encode_utf16().chain([0]).collect();
            let mut class: WNDCLASSW = std::mem::zeroed();
            class.lpfnWndProc = Some(on_message);
            class.hInstance = GetModuleHandleW(std::ptr::null());
            class.lpszClassName = name.as_ptr();
            RegisterClassW(&class);
            // A top-level window, since a message-only one isn't told.
            if CreateWindowExW(0, name.as_ptr(), name.as_ptr(), 0, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), class.hInstance, std::ptr::null()).is_null() {
                return;
            }
            let mut message = std::mem::zeroed();
            while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                DispatchMessageW(&message);
            }
        });
    }

    /// From here on, Ctrl+C, closing the console and signing out ask the running test to stop.
    pub fn watch_for_interrupt() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        unsafe {
            SetConsoleCtrlHandler(Some(on_ctrl), TRUE);
            SetProcessShutdownParameters(ENDED_FIRST, 0);
        }
        ONCE.call_once(listen_for_the_end_of_the_session);
    }

    /// Back to normal: Ctrl+C ends the program.
    pub fn stop_watching() {
        unsafe {
            SetConsoleCtrlHandler(Some(on_ctrl), FALSE);
        }
    }

    /// Whether a process that ended this way was ended by Ctrl+C, Ctrl+Break, a closed console or the user signing
    /// out.
    pub fn ended_from_outside(status: std::process::ExitStatus) -> bool {
        const STATUS_CONTROL_C_EXIT: u32 = 0xC000_013A;
        const DBG_TERMINATE_PROCESS: u32 = 0x4001_0004;
        status.code().is_some_and(|code| [STATUS_CONTROL_C_EXIT, DBG_TERMINATE_PROCESS].contains(&(code as u32)))
    }

    /// Whether a process of this number is running.
    pub fn is_running(process: u32) -> bool {
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, process);
            if handle.is_null() {
                // The process exists, though this program may not open it.
                return GetLastError() == ERROR_ACCESS_DENIED;
            }
            // A process that has ended can still be open somewhere.
            let mut code = 0;
            let known = GetExitCodeProcess(handle, &mut code) != 0;
            CloseHandle(handle);
            !known || code == STILL_ACTIVE as u32
        }
    }

    /// The room that the screen has for a window's content. Call it after a window was made, since the program knows
    /// the screen's scale only from then on.
    pub fn room_for_a_window() -> Option<super::Room> {
        unsafe {
            let mut free: RECT = std::mem::zeroed();
            // The screen without the task bar.
            if SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut free as *mut RECT as *mut _, 0) == 0 {
                return None;
            }
            let dpi = GetDpiForSystem().max(96);
            // What Windows puts around the content: the title and the lines at the edges.
            let around = |size: i32| GetSystemMetricsForDpi(size as _, dpi);
            let edge = around(SM_CYSIZEFRAME) + around(SM_CXPADDEDBORDER);
            let height = free.bottom - free.top - around(SM_CYCAPTION) - 2 * edge;
            // The window is 900 logical pixels wide (gui/ui/app.slint).
            Some(super::Room { x: free.left + (free.right - free.left - (900 * dpi / 96) as i32).max(0) / 2, y: free.top, height: (height as f32 / (dpi as f32 / 96.0)).floor() })
        }
    }

    /// How wide Windows shows a window's icon, in pixels: in its title and in the task bar.
    pub fn icon_sizes() -> [u32; 2] {
        unsafe {
            let dpi = GetDpiForSystem().max(96);
            [SM_CXSMICON, SM_CXICON].map(|size| GetSystemMetricsForDpi(size, dpi) as u32)
        }
    }

    /// Keeps Windows from putting the PC to sleep during a test, since load on the card doesn't count as use of the
    /// PC. The screen may still turn off. It applies to the calling thread and ends with it.
    pub fn keep_awake(on: bool) {
        unsafe {
            SetThreadExecutionState(if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS });
        }
    }

    /// What the graphics driver and Windows' display system wrote to the System event log in the last `last_secs`
    /// seconds, oldest first. Empty if the log can't be read.
    pub fn driver_events(last_secs: u64) -> Vec<DriverEvent> {
        let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let query = format!("*[System[(Provider[@Name='nvlddmkm'] or Provider[@Name='Display']) and TimeCreated[timediff(@SystemTime) <= {}]]]", last_secs * 1000);
        let mut events = Vec::new();
        unsafe {
            let results = EvtQuery(0, wide("System").as_ptr(), wide(&query).as_ptr(), EvtQueryChannelPath | EvtQueryForwardDirection);
            if results == 0 {
                return events;
            }
            while events.len() < 40 {
                let mut handles = [0isize; 8];
                let mut count = 0u32;
                if EvtNext(results, handles.len() as u32, handles.as_mut_ptr(), 2000, 0, &mut count) == 0 || count == 0 {
                    break;
                }
                for handle in &handles[..count as usize] {
                    // The first call only returns how many bytes the text needs.
                    let (mut bytes, mut properties) = (0u32, 0u32);
                    EvtRender(0, *handle, EvtRenderEventXml, 0, std::ptr::null_mut(), &mut bytes, &mut properties);
                    let mut text = vec![0u16; bytes as usize / 2 + 1];
                    if EvtRender(0, *handle, EvtRenderEventXml, text.len() as u32 * 2, text.as_mut_ptr() as *mut _, &mut bytes, &mut properties) != 0 {
                        let xml = String::from_utf16_lossy(&text);
                        events.extend(read_event_xml(xml.trim_end_matches('\0')));
                    }
                    EvtClose(*handle);
                }
            }
            EvtClose(results);
        }
        events
    }

    /// Opens the folder in Explorer.
    pub fn open_folder(folder: &Path) -> std::io::Result<()> {
        use std::os::windows::process::CommandExt;
        // By its full path, so that a file of that name in the current folder isn't started.
        let mut windows = [0u16; 260];
        let length = unsafe { GetWindowsDirectoryW(windows.as_mut_ptr(), windows.len() as u32) } as usize;
        if length == 0 || length >= windows.len() {
            return Err(std::io::Error::last_os_error());
        }
        let explorer = Path::new(&String::from_utf16_lossy(&windows[..length])).join("explorer.exe");
        // Always in quotes: to Explorer a comma ends a path.
        let mut folder_in_quotes = std::ffi::OsString::from("\"");
        folder_in_quotes.push(std::path::absolute(folder)?);
        folder_in_quotes.push("\"");
        Command::new(explorer).raw_arg(folder_in_quotes).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(|_| ())
    }

    pub fn local_time() -> LocalTime {
        let mut t = unsafe { std::mem::zeroed() };
        unsafe { GetLocalTime(&mut t) };
        LocalTime { year: t.wYear as i32, month: t.wMonth as u32, day: t.wDay as u32, hour: t.wHour as u32, minute: t.wMinute as u32, second: t.wSecond as u32 }
    }
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::fs::{File, TryLockError};
    use std::path::Path;
    use std::process::{Command, Stdio};

    /// Held while a run file is written. The mark is a lock on the file itself, which the system releases when the
    /// file is closed or the program ends.
    pub struct Writing;

    /// Creates a run file and marks it as being written for as long as the file is open. If it can't be marked
    /// (None), the run is written without the mark.
    pub fn create_run_file(path: &Path) -> std::io::Result<(File, Option<Writing>)> {
        let file = File::create_new(path)?;
        // `being_written` in another program holds the lock for a moment, so this is tried more than once.
        for _ in 0..50 {
            match file.try_lock() {
                Ok(()) => return Ok((file, Some(Writing))),
                Err(TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(1)),
                Err(TryLockError::Error(_)) => break,
            }
        }
        Ok((file, None))
    }

    /// Whether a program is writing this run file right now. The lock doesn't block reading.
    pub fn being_written(path: &Path) -> bool {
        File::open(path).is_ok_and(|file| matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)))
    }

    /// Opens the folder in the desktop's file manager.
    pub fn open_folder(folder: &Path) -> std::io::Result<()> {
        let mut opener = Command::new("xdg-open").arg(folder).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
        std::thread::spawn(move || opener.wait());
        Ok(())
    }

    pub const CUDA: &[&str] = &["libcuda.so.1"];
    pub const NVML: &[&str] = &["libnvidia-ml.so.1"];
    pub const NVENC: &[&str] = &["libnvidia-encode.so.1"];
    pub const NVDEC: &[&str] = &["libnvcuvid.so.1"];
    pub const VULKAN: &[&str] = &["libvulkan.so.1", "libvulkan.so"];

    pub fn open(name: &str) -> Result<libloading::Library, libloading::Error> {
        unsafe { libloading::Library::new(name) }
    }

    /// Linux has no event log.
    pub fn driver_events(_last_secs: u64) -> Vec<DriverEvent> {
        Vec::new()
    }

    /// Not needed on Linux: each load asks the kernel to end it when its parent dies (`child_setup`).
    pub fn tie_children_to_me() -> Result<(), String> {
        Ok(())
    }

    /// Not needed on Linux.
    pub fn use_the_callers_console() {}

    /// What Ctrl+C does to this program: the same in every shell on Linux.
    pub fn ctrl_c() -> CtrlC {
        CtrlC::Stops
    }

    /// Called first thing in a load.
    pub fn child_setup() {
        unsafe {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            if libc::getppid() == 1 {
                std::process::exit(0); // the parent was already gone
            }
            // Ctrl+C goes to the main program only, which then stops the loads.
            libc::signal(libc::SIGINT, libc::SIG_IGN);
        }
    }

    /// Ctrl+C, a request to end (`kill`, a time limit, the end of the session), and a terminal that was closed.
    const STOPS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

    extern "C" fn on_signal(signal: libc::c_int) {
        if signal != libc::SIGINT {
            ABOUT_TO_BE_ENDED.store(true, Ordering::Relaxed);
        }
        INTERRUPTED.store(true, Ordering::Relaxed);
    }

    /// From here on, Ctrl+C and closing the terminal ask the running test to stop.
    pub fn watch_for_interrupt() {
        for signal in STOPS {
            unsafe {
                libc::signal(signal, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
            }
        }
    }

    /// Back to normal: Ctrl+C ends the program.
    pub fn stop_watching() {
        for signal in STOPS {
            unsafe {
                libc::signal(signal, libc::SIG_DFL);
            }
        }
    }

    /// Whether a process that ended this way was ended by its terminal or by the end of the session.
    pub fn ended_from_outside(status: std::process::ExitStatus) -> bool {
        std::os::unix::process::ExitStatusExt::signal(&status).is_some_and(|signal| STOPS.contains(&signal))
    }

    /// Not implemented on Linux.
    pub fn room_for_a_window() -> Option<super::Room> {
        None
    }

    /// Whether a process of this number is running.
    pub fn is_running(process: u32) -> bool {
        unsafe { libc::kill(process as libc::pid_t, 0) == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM) }
    }

    /// Not implemented on Linux.
    pub fn keep_awake(_on: bool) {}

    pub fn local_time() -> LocalTime {
        unsafe {
            let now = libc::time(std::ptr::null_mut());
            let mut t: libc::tm = std::mem::zeroed();
            libc::localtime_r(&now, &mut t);
            LocalTime { year: t.tm_year + 1900, month: t.tm_mon as u32 + 1, day: t.tm_mday as u32, hour: t.tm_hour as u32, minute: t.tm_min as u32, second: t.tm_sec as u32 }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{being_written, create_run_file, ctrl_c_in, read_event_xml};
    use crate::text::how_to_stop;

    #[test]
    fn a_test_says_what_ctrl_c_does_where_it_was_started() {
        let said = |started_by: Option<&str>, prints_to_the_console: bool| how_to_stop(ctrl_c_in(started_by, prints_to_the_console));
        for shell in ["powershell.exe", "pwsh.exe", "PowerShell.EXE"] {
            // At the prompt, and with `| Out-Host`.
            assert_eq!((said(Some(shell), true), said(Some(shell), false)), ("Closing the terminal stops it.", "Ctrl+C ends it without a result."));
        }
        for other in [Some("cmd.exe"), Some("python.exe"), None] {
            assert_eq!((said(other, true), said(other, false)), ("Ctrl+C stops.", "Ctrl+C stops."));
        }
    }

    #[test]
    fn a_run_that_is_being_written_is_told_from_one_of_the_same_name_in_another_folder() {
        let all = std::env::temp_dir().join(format!("mogaki-marks-{}", std::process::id()));
        let [one, other] = ["one", "Other"].map(|folder| all.join(folder));
        for folder in [&one, &other] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let name = "run_20261221_100000_xbar.jsonl";
        let (_file, mark) = create_run_file(&one.join(name)).unwrap();
        assert!(mark.is_some());
        std::fs::write(other.join(name), "").unwrap();
        assert!(being_written(&one.join(name)) && !being_written(&other.join(name)));
        // The same file by another path.
        assert!(being_written(&other.join("..").join("one").join(name)));
        drop((_file, mark));
        assert!(!being_written(&one.join(name)));
        std::fs::remove_dir_all(&all).unwrap();
    }

    #[test]
    fn an_event_is_read_as_windows_writes_it() {
        let xml = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='nvlddmkm'/><EventID Qualifiers='49322'>153</EventID>\
            <Level>2</Level><TimeCreated SystemTime='2026-12-18T10:21:07.1234567Z'/><Channel>System</Channel></System>\
            <EventData><Data>\\Device\\Video3</Data><Data>Error occurred on GPUID: 100 &amp; more</Data><Data/><Binary>0000</Binary></EventData></Event>";
        let event = read_event_xml(xml).expect("an event");
        assert_eq!((event.source.as_str(), event.id, event.time.as_str()), ("nvlddmkm", 153, "2026-12-18T10:21:07.1234567Z"));
        assert_eq!(event.text, "\\Device\\Video3; Error occurred on GPUID: 100 & more");
    }

    #[test]
    fn an_event_with_double_quotes_and_no_strings_is_read_too() {
        let xml = r#"<Event><System><Provider Name="Display" Guid="{x}"/><EventID>4101</EventID><TimeCreated SystemTime="2026-12-18T10:21:09Z"/></System><EventData></EventData></Event>"#;
        let event = read_event_xml(xml).expect("an event");
        assert_eq!((event.source.as_str(), event.id, event.text.as_str()), ("Display", 4101, ""));
        assert!(read_event_xml("not an event").is_none());
    }
}

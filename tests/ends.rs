//! How the end of a test is decided: a report that a load sends after the stop counts, a load that has to be killed
//! counts as hung, and no load is blamed when the engine itself was held up. The loads are the pretend ones.
mod common;
use common::{mogaki, new_folder};
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, Instant};

/// The running processes of this program that the process of this number has started.
#[cfg(target_os = "linux")]
fn started_by(parent: u32) -> Vec<u32> {
    let of_the_parent = |process: &u32| std::fs::read_to_string(format!("/proc/{process}/status")).is_ok_and(|status| status.lines().any(|line| line.strip_prefix("PPid:").is_some_and(|of| of.trim() == parent.to_string())));
    std::fs::read_dir("/proc").unwrap().filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok()).filter(of_the_parent).collect()
}

#[cfg(windows)]
fn started_by(parent: u32) -> Vec<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut found = Vec::new();
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        assert!(all != INVALID_HANDLE_VALUE, "Windows gave no list of processes");
        let mut one: PROCESSENTRY32W = std::mem::zeroed();
        one.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(all, &mut one);
        while more != 0 {
            // A number is given out again once its process is gone, so an old process can name the same parent.
            let name = String::from_utf16_lossy(&one.szExeFile[..one.szExeFile.iter().position(|c| *c == 0).unwrap_or(one.szExeFile.len())]);
            if one.th32ParentProcessID == parent && name.eq_ignore_ascii_case("mogaki.exe") {
                found.push(one.th32ProcessID);
            }
            more = Process32NextW(all, &mut one);
        }
        CloseHandle(all);
    }
    found
}

/// A load that hangs doesn't hear that its engine is gone. It ends with the engine all the same, also when the engine
/// is ended by force and can't stop its loads itself.
#[cfg(any(windows, target_os = "linux"))]
#[test]
fn no_load_outlives_an_engine_that_is_ended_by_force() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    let folder = new_folder("ends_by_force");
    let mut engine = mogaki().args(["combined", "--lines", "--runs"]).arg(&folder).env("STRESS_FAKE", "sys=hang@0.3").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut lines = BufReader::new(engine.stdout.take().unwrap()).lines().map_while(Result::ok);
    assert!(lines.any(|line| line.contains(r#""type":"test_start""#)), "the test should have begun");
    // SYS hangs by now, and the engine doesn't count it as hung yet.
    std::thread::sleep(Duration::from_secs(1));
    let loads = started_by(engine.id());
    assert_eq!(loads.len(), 3, "the three loads of the test should be running: {loads:?}");
    assert!(common::lines_so_far(&folder).iter().all(|line| line["type"] != "loads_not_tied"), "the system should have tied the loads to the engine");
    engine.kill().unwrap();
    engine.wait().unwrap();
    let gone = Instant::now();
    while loads.iter().any(|load| mogaki::os::is_running(*load)) {
        let left: Vec<_> = loads.iter().filter(|load| mogaki::os::is_running(**load)).collect();
        assert!(gone.elapsed() < Duration::from_secs(5), "still running five seconds after their engine was ended: {left:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct Ended {
    code: i32,
    said: String,
    file: Vec<Value>,
    took: Duration,
}

impl Ended {
    fn all(&self, kind: &str) -> Vec<&Value> {
        self.file.iter().filter(|line| line["type"] == kind).collect()
    }
}

fn lines_in(folder: &Path) -> Vec<Value> {
    let file = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()).max().expect("a run file");
    std::fs::read_to_string(file).unwrap().lines().map(|line| serde_json::from_str(line).expect("every line is JSON")).collect()
}

/// `mogaki <words>` with pretend loads that follow `fake`.
fn ran(name: &str, words: &str, fake: &str) -> Ended {
    let (folder, started) = (new_folder(&format!("ends_{name}")), Instant::now());
    let out = mogaki().args(words.split_whitespace()).arg("--runs").arg(&folder).env("STRESS_FAKE", fake).output().unwrap();
    Ended { code: out.status.code().unwrap_or(-1), said: String::from_utf8_lossy(&out.stdout).into_owned(), file: lines_in(&folder), took: started.elapsed() }
}

#[test]
fn what_a_load_finds_in_its_last_check_counts() {
    let r = ran("late", "sys --for 1", "sys=late@0.2");
    assert!(r.code == 1 && r.said.contains("Error in SYS after 0:01: wrong data.\n"), "{}", r.said);
    assert_eq!((r.all("error").len(), r.file.last().unwrap()["kind"].as_str()), (1, Some("wrong_data")));

    let r = ran("late_driver", "combined --for 1", "sys=late-driver@0.2");
    assert!(r.code == 1 && r.said.contains("Error in SYS after 0:01: the driver reported an error.\n"), "{}", r.said);

    // With --keep-going the late report is counted.
    let r = ran("late_counted", "sys --keep-going --for 1", "sys=error@0.3,late@0.4");
    assert!(r.code == 3 && r.said.contains("Errors in SYS: wrong data 2 times in 0:01.\n"), "{}", r.said);
}

#[test]
fn what_the_other_loads_say_after_an_error_is_in_the_run_file() {
    let r = ran("late_other", "combined --for 60", "xbar=error@0.5;sys=late@0.2");
    assert!(r.code == 1 && r.said.contains("Error in XBAR after 0:0"), "{}", r.said);
    let errors: Vec<_> = r.all("error").iter().map(|line| line["load"].as_str().unwrap().to_string()).collect();
    assert_eq!(errors, ["xbar", "sys"]);
    // What was counted before the error that ended the test is in the last line of its file, and under the result.
    let r = ran("counted_then_crash", "combined --keep-going --for 60", "xbar=error@0.3,error@0.5;sys=crash@0.8");
    assert!(r.code == 1 && r.said.contains("Error in SYS after 0:01: it ended unexpectedly.\nErrors in XBAR: wrong data 2 times in 0:01.\n"), "{}", r.said);
    assert_eq!(r.file.last().unwrap()["counted"], serde_json::json!({"xbar": 2}));
}

#[test]
fn a_load_that_has_to_be_ended_by_force_has_stopped_responding() {
    // It goes silent half a second before the stop, too late for the engine to notice, and ignores the stop.
    let r = ran("silent", "sys --for 1", "sys=hang@0.5");
    assert!(r.code == 1 && r.said.contains("Error in SYS after 0:01: it stopped responding.\n"), "{}", r.said);
    assert_eq!(r.all("load_killed").len(), 1);
    assert!(r.took < Duration::from_secs(20 + common::LOG_WAIT_SECS), "{:?}", r.took);
}

#[test]
fn a_video_session_that_does_not_start_is_no_error_at_the_stop_either() {
    // The driver still isn't answering when the test is stopped. Until then the load is started again and again.
    let r = ran("stuck", "combined --for 0.7", "video=stuck@0.5");
    assert!(r.code == 0 && r.said.contains("No Errors Found\n"), "{}", r.said);
}

#[test]
fn an_error_while_another_load_is_still_starting_ends_the_test() {
    let r = ran("early_crash", "combined --for 3", "sys=crash@0.4,ready@1");
    assert!(r.code == 1 && r.said.contains("Error in SYS before the test began: it ended unexpectedly.\n"), "{}", r.said);
    let r = ran("early_error", "combined --for 3", "xbar=error@0.4;sys=ready@1");
    assert!(r.code == 1 && r.said.contains("Error in XBAR before the test began: wrong data.\n"), "{}", r.said);
}

#[test]
fn the_time_counts_from_when_every_load_is_ready() {
    let r = ran("late_ready", "combined --for 1", "sys=ready@2");
    assert!(r.said.contains("XBAR   0:01\n  SYS    0:01\n  Video  0:01\n"), "{}", r.said);
}

#[test]
fn a_load_that_ends_without_being_asked_to_is_an_error() {
    let r = ran("done", "combined --for 60", "xbar=done@0.5");
    assert!(r.code == 1 && r.said.contains("Error in XBAR after 0:0") && r.said.contains(": it ended unexpectedly.\n"), "{}", r.said);
}

#[test]
fn something_that_is_no_message_does_no_harm() {
    let r = ran("noise", "sys --for 1", "sys=noise@0.2");
    assert!(r.code == 0 && r.said.contains("No Errors Found\n  SYS    0:01\n"), "{}", r.said);
    // What comes after the noise is still read.
    let r = ran("noise_error", "sys --for 60", "sys=noise@0.2,error@0.5");
    assert_eq!(r.code, 1, "{}", r.said);
}

/// Starts a test and pauses the engine once the test has run for `from` seconds, for `held` seconds. Its loads run
/// on. How long a start takes differs from PC to PC, so the pause is counted from what the run file says.
#[cfg(unix)]
fn held_up(name: &str, words: &str, fake: &str, from: f64, held: f64) -> Ended {
    let (folder, started) = (new_folder(&format!("ends_{name}")), Instant::now());
    let engine = mogaki().args(words.split_whitespace()).arg("--runs").arg(&folder).env("STRESS_FAKE", fake).env("STRESS_HANG_SECS", "1.5")
        .stdout(std::process::Stdio::piped()).spawn().unwrap();
    common::wait_until_tested(&folder, from);
    unsafe { libc::kill(engine.id() as i32, libc::SIGSTOP) };
    std::thread::sleep(Duration::from_secs_f64(held));
    unsafe { libc::kill(engine.id() as i32, libc::SIGCONT) };
    let out = engine.wait_with_output().unwrap();
    Ended { code: out.status.code().unwrap_or(-1), said: String::from_utf8_lossy(&out.stdout).into_owned(), file: lines_in(&folder), took: started.elapsed() }
}

#[cfg(unix)]
#[test]
fn an_engine_that_was_held_up_blames_no_load_and_does_not_count_that_time() {
    let r = held_up("held", "combined --for 3", "xbar=", 1.0, 3.0);
    assert!(r.code == 0 && r.said.contains("XBAR   0:03\n"), "{}", r.said);
    // Three seconds of test, and three while the engine was paused.
    assert!(r.took > Duration::from_millis(5900), "{:?}", r.took);
    assert_eq!(r.all("held_up").len(), 1, "{:?}", r.file);
    // A load that really hangs is still found.
    let r = held_up("held_and_hung", "combined --for 60", "sys=hang@1", 1.0, 3.0);
    assert!(r.code == 1 && r.said.contains("Error in SYS") && r.said.contains("it stopped responding"), "{}", r.said);
}

#[cfg(unix)]
#[test]
fn a_test_that_is_ended_from_outside_gets_its_end() {
    for (name, signal) in [("int", libc::SIGINT), ("term", libc::SIGTERM), ("hup", libc::SIGHUP)] {
        let folder = new_folder(&format!("ends_signal_{name}"));
        let engine = mogaki().args(["combined", "--runs"]).arg(&folder).env("STRESS_FAKE", "xbar=").stdout(std::process::Stdio::piped()).spawn().unwrap();
        common::wait_until_tested(&folder, 0.6);
        unsafe { libc::kill(engine.id() as i32, signal) };
        let out = engine.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{name}: {}", String::from_utf8_lossy(&out.stdout));
        assert_eq!(lines_in(&folder).last().unwrap()["result"], "no_errors", "{name}");
    }
}

/// Starts `mogaki <words>` with pretend loads that follow `fake`, and leaves it running. Returns it, the folder of
/// its run, and when it was started.
#[cfg(unix)]
fn start(name: &str, words: &str, fake: &str, env: &[(&str, &str)]) -> (std::process::Child, std::path::PathBuf, Instant) {
    let (folder, started) = (new_folder(&format!("ends_{name}")), Instant::now());
    let mut engine = mogaki();
    engine.args(words.split_whitespace()).arg("--runs").arg(&folder).env("STRESS_FAKE", fake).stdout(std::process::Stdio::piped());
    for (name, value) in env {
        engine.env(name, value);
    }
    (engine.spawn().unwrap(), folder, started)
}

#[cfg(unix)]
fn signal(engine: &std::process::Child, signal: libc::c_int) {
    unsafe { libc::kill(engine.id() as i32, signal) };
}

/// What a test that `start` started has said and saved, once it has ended.
#[cfg(unix)]
fn ended(engine: std::process::Child, folder: &Path, started: Instant) -> Ended {
    let out = engine.wait_with_output().unwrap();
    Ended { code: out.status.code().unwrap_or(-1), said: String::from_utf8_lossy(&out.stdout).into_owned(), file: lines_in(folder), took: started.elapsed() }
}

/// The first line and the exit code of `mogaki show` for the run in this folder.
#[cfg(unix)]
fn shown(folder: &Path) -> (String, Option<i32>) {
    let file = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()).max().expect("a run file");
    let show = mogaki().arg("show").arg(file).output().unwrap();
    (String::from_utf8_lossy(&show.stdout).lines().next().unwrap_or_default().to_string(), show.status.code())
}

#[cfg(unix)]
#[test]
fn a_load_that_is_cut_off_as_the_system_ends_the_program_leaves_a_run_that_did_not_finish() {
    // SYS is the last load to get ready, and from then on it says nothing and ignores the stop. Half a second into
    // the test the system tells the program to end, as when the PC is shut down, and three seconds later the load is
    // ended by force. That is too soon to tell a load that hangs from one that is slow to stop, so the run gets no end.
    let (engine, folder, started) = start("cut_off", "combined", "sys=ready@1.5,hang@1.5", &[]);
    common::wait_until_tested(&folder, 0.5);
    let told = Instant::now();
    signal(&engine, libc::SIGTERM);
    let r = ended(engine, &folder, started);
    assert!(told.elapsed() < Duration::from_secs(7), "{:?}", told.elapsed());
    assert_eq!((r.all("load_killed").len(), r.all("run_end").len(), r.all("test_error").len()), (1, 0, 0), "{:?}", r.file.last());
    assert!(r.code == 4 && r.said.contains("\nThis run didn't finish.\n") && !r.said.contains("No Errors Found"), "{}: {}", r.code, r.said);
    // The saved run reads the same.
    assert_eq!(shown(&folder), ("This run didn't finish.".to_string(), Some(4)));
}

#[cfg(unix)]
#[test]
fn wrong_data_that_was_counted_is_still_the_result_of_a_run_that_was_cut_off() {
    let (engine, folder, started) = start("cut_off_counted", "combined --keep-going", "xbar=error@1.8;sys=ready@1.5,hang@1.5", &[]);
    common::wait_for(&folder, "the wrong data to be counted", |lines| lines.iter().any(|line| line["type"] == "counted"));
    common::wait_until_tested(&folder, 0.5);
    signal(&engine, libc::SIGTERM);
    let r = ended(engine, &folder, started);
    assert_eq!((r.all("counted").len(), r.all("load_killed").len(), r.all("run_end").len()), (1, 1, 0), "{:?}", r.file.last());
    assert!(r.code == 3 && r.said.contains("\nErrors in XBAR: wrong data once in 0:0") && r.said.contains("\nThis run didn't finish.\n"), "{}: {}", r.code, r.said);
    let (first, code) = shown(&folder);
    assert!(first.starts_with("Errors in XBAR: wrong data once in 0:0") && code == Some(3), "{first}");
}

/// A library that is loaded before the system's own and tells the program that its own file is the one named in
/// `OTHER_LOAD`. The engine starts its loads from its own file, so it starts that one instead.
#[cfg(target_os = "linux")]
const ANOTHER_FILE: &str = r#"
use std::ffi::{c_char, c_int, c_long, CStr};
use std::os::unix::ffi::OsStrExt;
extern "C" { fn syscall(number: c_long, ...) -> c_long; }
#[no_mangle]
pub unsafe extern "C" fn readlink(path: *const c_char, buf: *mut c_char, size: usize) -> isize {
    match std::env::var_os("OTHER_LOAD") {
        Some(other) if CStr::from_ptr(path).to_bytes() == b"/proc/self/exe" => {
            let n = other.as_bytes().len().min(size);
            std::ptr::copy_nonoverlapping(other.as_bytes().as_ptr() as *const c_char, buf, n);
            n as isize
        }
        _ => syscall(NUMBER, FOLDER as c_int, path, buf, size) as isize,
    }
}
"#;

/// A script for the shell that stands for a load: it says that it is ready, prints what `IT_PRINTS` holds, and
/// waits to be asked to stop. Then it says that it is done, and goes on with what `AFTER_IT_IS_DONE` holds.
#[cfg(target_os = "linux")]
const A_LOAD_THAT_PRINTS: &str = r#"printf '%s\n' '{"type":"ready","info":"a script"}'
printf '%s' "$IT_PRINTS"
cat > /dev/null
printf '%s\n' '{"type":"done"}'
$AFTER_IT_IS_DONE
"#;

/// The folder to start the engine in, with `LD_PRELOAD` at its `another.so` and `OTHER_LOAD` at the shell, so that
/// its loads are that script.
#[cfg(target_os = "linux")]
fn another_load() -> &'static Path {
    static BUILT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    BUILT.get_or_init(|| {
        let folder = new_folder("ends_another_load");
        std::fs::write(folder.join("another.rs"), ANOTHER_FILE.replace("NUMBER", &libc::SYS_readlinkat.to_string()).replace("FOLDER", &format!("({})", libc::AT_FDCWD))).unwrap();
        let made = std::process::Command::new("rustc").args(["--edition", "2021", "--crate-type", "cdylib", "-o"]).arg(folder.join("another.so")).arg(folder.join("another.rs")).output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        // The engine starts its loads as `<its own file> load ...`. With the shell as that file, the shell runs the
        // script named `load` in the folder that the engine was started in.
        std::fs::write(folder.join("load"), A_LOAD_THAT_PRINTS).unwrap();
        folder
    })
}

/// `mogaki sys --for 1` with a SYS load that prints this on its output, which a pretend load can't be told to do.
#[cfg(target_os = "linux")]
fn with_a_load_that_prints(name: &str, printed: &str) -> Ended {
    let built = another_load();
    let (folder, started) = (new_folder(&format!("ends_{name}")), Instant::now());
    let out = mogaki().args(["sys", "--for", "1", "--runs"]).arg(&folder).current_dir(built).env("STRESS_FAKE", "sys=").env("LD_PRELOAD", built.join("another.so")).env("OTHER_LOAD", "/bin/sh").env("IT_PRINTS", printed).output().unwrap();
    Ended { code: out.status.code().unwrap_or(-1), said: String::from_utf8_lossy(&out.stdout).into_owned(), file: lines_in(&folder), took: started.elapsed() }
}

#[cfg(target_os = "linux")]
#[test]
fn a_message_that_shares_its_line_with_other_text_is_read() {
    const ERROR: &str = r#"{"type": "error", "count": 1, "what": "one wrong word"}"#;
    // A library's text before the message, with braces of its own; text after the message; two messages on a line.
    let shared = [format!("layer: VkExtent2D {{width 4}} {ERROR}\n"), format!("{ERROR} and more text\n"), format!("{{\"type\": \"progress\", \"speed\": 1.0}}{ERROR}\n")];
    for (n, line) in shared.iter().enumerate() {
        let r = with_a_load_that_prints(&format!("shared_line_{n}"), line);
        assert!(r.code == 1 && r.said.contains("Error in SYS") && r.said.contains(": wrong data.\n"), "{line}{}: {}", r.code, r.said);
        assert_eq!(r.all("test_error")[0]["detail"], "one wrong word", "{line}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn what_a_load_prints_that_is_no_message_is_kept_in_the_run_file() {
    // Text with a brace, a message of a type that the engine doesn't know, and an object that only holds a message.
    let r = with_a_load_that_prints("no_message", "{width 4}\n{\"type\": \"Error\", \"what\": \"one wrong word\"}\n{\"about\": {\"type\": \"error\"}}\n");
    assert!(r.code == 0 && r.said.contains("No Errors Found\n  SYS    0:01\n"), "{}: {}", r.code, r.said);
    let kept: Vec<_> = r.all("not_a_message").iter().map(|line| (line["load"].as_str().unwrap_or(""), line["text"].as_str().unwrap_or(""))).collect();
    assert_eq!(kept, [("sys", "{width 4}"), ("sys", r#"{"type": "Error", "what": "one wrong word"}"#), ("sys", r#"{"about": {"type": "error"}}"#)]);
}

#[test]
fn wrong_data_that_a_load_finds_while_another_is_still_starting_is_counted_like_any_other() {
    // XBAR is ready and at work while SYS is still starting, and finds wrong data then. With "Stop on error" that
    // ends the test (above). Without it, it is counted, and is in the result of the test that follows.
    let r = ran("early_counted", "combined --keep-going --for 1", "xbar=error@0.3;sys=ready@1.5");
    assert!(r.code == 3 && r.said.contains("Errors in XBAR: wrong data once in 0:01.\n"), "{}", r.said);
    let all_ready = r.all("load_ready").iter().filter_map(|line| line["t"].as_f64()).fold(0.0, f64::max);
    assert!(r.all("counted")[0]["t"].as_f64().unwrap() < all_ready, "{:?}", r.all("counted"));
    assert_eq!(r.file.last().unwrap()["counted"], serde_json::json!({"xbar": 1}));
}

#[cfg(unix)]
#[test]
fn wrong_data_that_was_counted_is_the_result_of_a_test_that_was_stopped_before_it_began() {
    // SYS never gets ready here, and the test is stopped while it waits for it.
    let (engine, folder, started) = start("early_counted_stopped", "combined --keep-going", "xbar=error@0.3;sys=ready@1000", &[]);
    common::wait_for(&folder, "the wrong data to be counted", |lines| lines.iter().any(|line| line["type"] == "counted"));
    signal(&engine, libc::SIGINT);
    let r = ended(engine, &folder, started);
    assert!(r.code == 3 && r.said.contains("Errors in XBAR: wrong data once in 0:00.\n"), "{}: {}", r.code, r.said);
    assert_eq!(r.file.last().unwrap()["result"], "errors_counted");
}

#[cfg(unix)]
#[test]
fn a_load_that_is_stopped_while_it_was_getting_ready_is_no_error() {
    // SYS is still setting up and doesn't hear the stop, like a load that is busy in the driver. It gets as long as
    // any load to stop and is then ended by force. It was within its time to get ready, so nothing is known against
    // it.
    let (engine, folder, started) = start("stopped_while_starting", "combined", "sys=hang@0,ready@50", &[]);
    let since = |lines: &[Value]| lines.iter().find(|line| line["type"] == "load_start" && line["load"] == "sys").and_then(|line| Some(lines.last()?["t"].as_f64()? - line["t"].as_f64()?));
    common::wait_for(&folder, "SYS to have been starting for a second", |lines| since(lines).is_some_and(|secs| secs >= 1.0));
    signal(&engine, libc::SIGINT);
    let r = ended(engine, &folder, started);
    assert!(r.code == 2 && r.said.contains("\nNothing Ran\n") && !r.said.contains("Error in"), "{}: {}", r.code, r.said);
    let killed = r.all("load_killed");
    assert_eq!((killed.len(), killed[0]["load"].as_str(), r.file.last().unwrap()["result"].as_str()), (1, Some("sys"), Some("nothing_ran")));
}

#[cfg(unix)]
#[test]
fn a_pause_of_the_engine_while_the_loads_are_stopped_is_not_taken_off_the_errors_time() {
    // SYS hangs. After four seconds the test is ended from outside, and the engine is held up for a second and a half
    // while it waits for SYS to stop.
    let (engine, folder, started) = start("held_at_the_stop", "combined", "sys=hang@0", &[]);
    common::wait_until_tested(&folder, 4.0);
    signal(&engine, libc::SIGTERM);
    let lines = common::wait_for(&folder, "the test's end", |lines| lines.iter().any(|line| line["type"] == "test_end"));
    signal(&engine, libc::SIGSTOP);
    std::thread::sleep(Duration::from_millis(1500));
    signal(&engine, libc::SIGCONT);
    let r = ended(engine, &folder, started);
    assert!(r.code == 1 && r.said.contains(": it stopped responding.\n"), "{}: {}", r.code, r.said);
    let (tested, after) = (common::run_of(&lines).test_secs().unwrap(), r.all("test_error")[0]["after_secs"].as_f64().unwrap());
    assert!((after - tested).abs() < 0.7, "the test ran for {tested} s, and the error is said after {after} s");
}

#[cfg(target_os = "linux")]
#[test]
fn a_load_that_is_ended_from_outside_gets_the_time_of_its_end() {
    let (engine, folder, started) = start("ended_load", "combined", "xbar=", &[]);
    common::wait_until_tested(&folder, 1.0);
    // The SYS load is the engine's child that was started as SYS.
    let of_the_engine = |process: &u32| std::fs::read_to_string(format!("/proc/{process}/status")).is_ok_and(|status| status.lines().any(|line| line.strip_prefix("PPid:").is_some_and(|parent| parent.trim() == engine.id().to_string())));
    let as_sys = |process: &u32| std::fs::read(format!("/proc/{process}/cmdline")).is_ok_and(|words| words.split(|byte| *byte == 0).any(|word| word == b"sys"));
    let sys = std::fs::read_dir("/proc").unwrap().filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok()).find(|process| of_the_engine(process) && as_sys(process)).expect("the SYS load");
    unsafe { libc::kill(sys as i32, libc::SIGTERM) };
    let r = ended(engine, &folder, started);
    assert!(r.code == 1 && r.said.contains("Error in SYS") && r.said.contains(": it ended unexpectedly.\n"), "{}: {}", r.code, r.said);
    // The engine waits a moment to see whether it is being ended too. That wait isn't part of the error's time.
    let ended_at = r.all("load_end").iter().find(|line| line["load"] == "sys").unwrap()["t"].as_f64().unwrap();
    let (began, after) = (common::run_of(&r.file).test_began.unwrap(), r.all("test_error")[0]["after_secs"].as_f64().unwrap());
    assert!(after <= ended_at - began + 0.3, "SYS ended {:.2} s into the test, and the error is said after {after} s", ended_at - began);
}

#[cfg(target_os = "linux")]
#[test]
fn a_message_behind_a_printed_matrix_is_read() {
    // Sixteen groups in braces before the message, as a library prints a matrix of four by four.
    let matrix = (0..16).map(|n| format!("{{{n}, {n}, {n}, {n}}}")).collect::<Vec<_>>().join(" ");
    let r = with_a_load_that_prints("behind_a_matrix", &format!("matrix: {matrix} {{\"type\": \"error\", \"count\": 1, \"what\": \"one wrong word\"}}\n"));
    assert!(r.code == 1 && r.said.contains("Error in SYS") && r.said.contains(": wrong data.\n"), "{}: {}", r.code, r.said);
    assert_eq!(r.all("test_error")[0]["detail"], "one wrong word");
}

#[cfg(unix)]
#[test]
fn a_terminal_that_is_closed_ends_the_loads_as_well_and_the_run_did_not_finish() {
    // A terminal that is closed signals every process that was started in it, so the loads too. They end at once,
    // without the check that a load makes when it is asked to stop.
    let (folder, started) = (new_folder("ends_terminal"), Instant::now());
    let mut engine = mogaki();
    engine.args(["combined", "--runs"]).arg(&folder).env("STRESS_FAKE", "xbar=").stdout(std::process::Stdio::piped());
    // The engine and its loads are a group of their own, as the processes of one command in a terminal are.
    std::os::unix::process::CommandExt::process_group(&mut engine, 0);
    let engine = engine.spawn().unwrap();
    common::wait_until_tested(&folder, 0.6);
    unsafe { libc::kill(-(engine.id() as i32), libc::SIGHUP) };
    let r = ended(engine, &folder, started);
    assert!(r.all("load_end").iter().any(|line| line["exit"].as_str().is_some_and(|exit| exit.contains("signal: 1"))), "{:?}", r.all("load_end"));
    assert_eq!((r.all("run_end").len(), r.all("test_error").len()), (0, 0), "{:?}", r.file.last());
    assert!(r.code == 4 && r.said.contains("\nThis run didn't finish.\n") && !r.said.contains("No Errors Found"), "{}: {}", r.code, r.said);
    assert_eq!(shown(&folder), ("This run didn't finish.".to_string(), Some(4)));
}

#[cfg(target_os = "linux")]
#[test]
fn a_load_that_made_its_last_check_and_whose_process_stays_does_not_cut_the_run_short() {
    // The system ends the program. The SYS load hears the stop and says that it is done, but its process doesn't go
    // away and is ended by force three seconds later. Nothing of the test is missing.
    let built = another_load();
    let (folder, started) = (new_folder("ends_done_and_stays"), Instant::now());
    let engine = mogaki().args(["sys", "--runs"]).arg(&folder).current_dir(built).env("STRESS_FAKE", "sys=").env("LD_PRELOAD", built.join("another.so")).env("OTHER_LOAD", "/bin/sh")
        .env("AFTER_IT_IS_DONE", "exec sleep 30").stdout(std::process::Stdio::piped()).spawn().unwrap();
    common::wait_until_tested(&folder, 0.6);
    signal(&engine, libc::SIGTERM);
    let r = ended(engine, &folder, started);
    assert_eq!((r.all("load_killed").len(), r.all("run_end").len()), (1, 1), "{:?}", r.file);
    assert!(r.code == 0 && r.said.contains("No Errors Found\n"), "{}: {}", r.code, r.said);
}

/// Whether the run file has this load as ready.
#[cfg(unix)]
fn ready(load: &'static str) -> impl Fn(&[Value]) -> bool {
    move |lines| lines.iter().any(|line| line["type"] == "load_ready" && line["load"] == load)
}

/// How many ends the run file has, and the result of its last line.
#[cfg(unix)]
fn end_of(r: &Ended) -> (usize, Option<&str>) {
    (r.all("run_end").len(), r.file.last().unwrap()["result"].as_str())
}

#[cfg(unix)]
#[test]
fn a_run_that_is_cut_off_while_the_references_are_recorded_says_that_nothing_ran() {
    // The recording of the video references says nothing more and ignores the stop. The system tells the program to
    // end, and three seconds later the recording is ended by force. No test had begun, so none was cut off.
    let (engine, folder, started) = start("cut_off_while_recording", "combined", "video-ref=hang@0.2", &[]);
    common::wait_for(&folder, "the recording to be ready", ready("video-ref"));
    // It hangs a fifth of a second after its start. A stop before that would still be heard.
    std::thread::sleep(Duration::from_millis(500));
    signal(&engine, libc::SIGTERM);
    let r = ended(engine, &folder, started);
    assert!(r.code == 2 && r.said.contains("\nNothing Ran\n") && !r.said.contains("didn't finish"), "{}: {}", r.code, r.said);
    assert_eq!((r.all("load_killed").len(), end_of(&r)), (1, (1, Some("nothing_ran"))), "{:?}", r.file.last());
    assert_eq!(shown(&folder), ("Nothing Ran".to_string(), Some(2)));
}

#[cfg(unix)]
#[test]
fn a_terminal_that_is_closed_before_the_test_began_leaves_a_run_in_which_nothing_ran() {
    // XBAR is ready and SYS isn't, so the test hasn't begun. The loads end with the program.
    let (folder, started) = (new_folder("ends_terminal_before_the_test"), Instant::now());
    let mut engine = mogaki();
    engine.args(["combined", "--runs"]).arg(&folder).env("STRESS_FAKE", "sys=ready@1000").stdout(std::process::Stdio::piped());
    std::os::unix::process::CommandExt::process_group(&mut engine, 0);
    let engine = engine.spawn().unwrap();
    common::wait_for(&folder, "XBAR to be ready", ready("xbar"));
    unsafe { libc::kill(-(engine.id() as i32), libc::SIGHUP) };
    let r = ended(engine, &folder, started);
    assert!(r.all("load_end").iter().any(|line| line["exit"].as_str().is_some_and(|exit| exit.contains("signal: 1"))), "{:?}", r.all("load_end"));
    assert!(r.code == 2 && r.said.contains("\nNothing Ran\n") && !r.said.contains("didn't finish"), "{}: {}", r.code, r.said);
    assert_eq!(end_of(&r), (1, Some("nothing_ran")), "{:?}", r.file.last());
}

#[cfg(unix)]
#[test]
fn wrong_data_that_was_counted_is_the_result_of_a_run_that_was_cut_off_before_its_test_began() {
    // As when the user stops such a test. XBAR reports wrong data and then ignores the stop, and SYS never gets ready.
    let (engine, folder, started) = start("cut_off_before_the_test_after_wrong_data", "combined --keep-going", "xbar=error@0.3,hang@0.5;sys=ready@1000", &[]);
    common::wait_for(&folder, "the wrong data to be counted", |lines| lines.iter().any(|line| line["type"] == "counted"));
    std::thread::sleep(Duration::from_millis(500));
    signal(&engine, libc::SIGTERM);
    let r = ended(engine, &folder, started);
    assert!(r.code == 3 && r.said.contains("Errors in XBAR: wrong data once in 0:00.\n") && !r.said.contains("didn't finish"), "{}: {}", r.code, r.said);
    // Only XBAR had to be ended by force: SYS heard the stop while it was getting ready.
    assert_eq!((r.all("load_killed").len(), end_of(&r)), (1, (1, Some("errors_counted"))), "{:?}", r.file.last());
}

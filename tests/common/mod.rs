//! Shared by the tests: run files that they write themselves, folders for them, and the program.
#![allow(dead_code)]

use std::path::PathBuf;
use std::process::Command;

/// After an error other than wrong data, the program on Windows waits up to 25 seconds for an entry of the graphics
/// driver in Windows' event log before it ends. A test that limits how long such a run takes allows for that.
pub const LOG_WAIT_SECS: u64 = if cfg!(windows) { 25 } else { 0 };

/// The start of a run file: a combined test of one minute with two readings. The file's last lines are below.
pub const START: &str = r#"{"t":0.0,"type":"run_start","v":1,"gpu":"A card","driver":"1.0","test":"combined","started":"2026-12-19 10:00:00","loads":["xbar","sys"]}
{"t":0.0,"type":"test_start","loads":["xbar","sys"]}
{"t":1.0,"type":"load_ready","load":"xbar","info":""}
{"t":1.0,"type":"load_ready","load":"sys","info":""}
{"t":1.5,"type":"sample","temp":60,"watts":300.0,"core":2800,"mem":14000,"video":2700,"limit":0,"xbar_gbs":4000.0,"sys_gbs":150.0}
{"t":61.0,"type":"sample","temp":61,"watts":310.0,"core":2850,"mem":14000,"video":2650,"limit":0,"xbar_gbs":4000.0,"sys_gbs":150.0}
"#;
pub const NO_ERRORS: &str = r#"{"t":61.5,"type":"run_end","result":"no_errors","tested_secs":{"xbar":60.0,"sys":60.0},"left_out":[]}
"#;
pub const AN_ERROR: &str = r#"{"t":61.2,"type":"error","load":"sys","kind":"wrong_data","what":"2 wrong words"}
{"t":61.2,"type":"test_error","load":"sys","kind":"wrong_data","during":"the test","after_secs":60.2,"detail":"2 wrong words"}
{"t":61.5,"type":"run_end","result":"error","load":"sys","kind":"wrong_data","during":"the test","after_secs":60.2}
"#;

/// An empty folder of this name among the tests' files. Debug and release builds have separate ones, so both can be
/// tested at the same time.
pub fn new_folder(name: &str) -> PathBuf {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(if cfg!(debug_assertions) { "debug" } else { "release" }).join(name);
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

/// The program, ready for its arguments, without any `STRESS_…` variable that is set in the shell.
pub fn mogaki() -> Command {
    let mut mogaki = Command::new(env!("CARGO_BIN_EXE_mogaki"));
    std::env::vars_os().map(|(name, _)| name).filter(|name| name.to_string_lossy().starts_with("STRESS_")).for_each(|name| {
        mogaki.env_remove(name);
    });
    mogaki
}

/// The lines of the newest run file in this folder.
pub fn newest_run(folder: &std::path::Path) -> Vec<serde_json::Value> {
    let file = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()).max().expect("a run file");
    std::fs::read_to_string(file).unwrap().lines().map(|line| serde_json::from_str(line).expect("every line is JSON")).collect()
}

/// The folder with the stand-in for the libraries of NVIDIA's driver (`standin/driver.rs`). A program started with
/// `LD_LIBRARY_PATH` set to it runs the real loads without a card. The stand-in is built once for each version of its
/// source and shared by tests that run at the same time.
#[cfg(target_os = "linux")]
pub fn standin() -> &'static PathBuf {
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::sync::OnceLock;
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER.get_or_init(|| {
        let mut version = DefaultHasher::new();
        (include_str!("../standin/driver.rs"), include_str!("../standin/vulkan.rs"), include_str!("../../src/nv/video_sys.rs")).hash(&mut version);
        let all = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        let folder = all.join(format!("standin_{:016x}", version.finish()));
        if !folder.exists() {
            let new = all.join(format!("standin_new_{}", std::process::id()));
            std::fs::create_dir_all(&new).unwrap();
            let built = Command::new("rustc").args(["--edition", "2021", "--crate-type", "cdylib", "--crate-name", "standin", "-C", "strip=symbols", "-C", "opt-level=2", "-o"])
                .arg(new.join("libcuda.so.1")).arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/standin/driver.rs")).output().expect("rustc");
            assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
            for name in ["libnvidia-encode.so.1", "libnvcuvid.so.1", "libnvidia-ml.so.1", "libvulkan.so.1"] {
                std::os::unix::fs::symlink("libcuda.so.1", new.join(name)).unwrap();
            }
            // Another test may have built it first. Its folder is used then.
            if std::fs::rename(&new, &folder).is_err() {
                let _ = std::fs::remove_dir_all(&new);
            }
        }
        folder
    })
}

/// The folder with the go-between for Vulkan (`standin/go_between.rs`). A program started with `LD_LIBRARY_PATH` set
/// to it reaches the real Vulkan through it, and `STANDIN` says what the go-between holds back. It is built once
/// for each version of its source, as the stand-in is.
#[cfg(target_os = "linux")]
pub fn go_between() -> &'static PathBuf {
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::sync::OnceLock;
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER.get_or_init(|| {
        let mut version = DefaultHasher::new();
        include_str!("../standin/go_between.rs").hash(&mut version);
        let all = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        let folder = all.join(format!("go_between_{:016x}", version.finish()));
        if !folder.exists() {
            let new = all.join(format!("go_between_new_{}", std::process::id()));
            std::fs::create_dir_all(&new).unwrap();
            let built = Command::new("rustc").args(["--edition", "2021", "--crate-type", "cdylib", "--crate-name", "go_between", "-C", "strip=symbols", "-C", "opt-level=2", "-o"])
                .arg(new.join("libvulkan.so.1")).arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/standin/go_between.rs")).output().expect("rustc");
            assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
            // Another test may have built it first. Its folder is used then.
            if std::fs::rename(&new, &folder).is_err() {
                let _ = std::fs::remove_dir_all(&new);
            }
        }
        folder
    })
}

/// The lines of the newest run file in this folder, as far as it is written.
pub fn lines_so_far(folder: &std::path::Path) -> Vec<serde_json::Value> {
    let newest = std::fs::read_dir(folder).ok().and_then(|entries| entries.filter_map(|entry| Some(entry.ok()?.path())).max());
    let text = newest.and_then(|file| std::fs::read(file).ok()).unwrap_or_default();
    String::from_utf8_lossy(&text).lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

/// The run that these lines belong to.
pub fn run_of(lines: &[serde_json::Value]) -> mogaki::run::Run {
    let mut run = mogaki::run::Run::default();
    lines.iter().for_each(|line| run.take(line));
    run
}

/// Waits until the run file in this folder has what `seen` looks for, and returns its lines. A test that does
/// something to a running program waits for what the program has written, since how long a start takes differs
/// from PC to PC. Gives up after a minute.
pub fn wait_for(folder: &std::path::Path, what: &str, seen: impl Fn(&[serde_json::Value]) -> bool) -> Vec<serde_json::Value> {
    let waiting = std::time::Instant::now();
    loop {
        let lines = lines_so_far(folder);
        if seen(&lines) {
            return lines;
        }
        assert!(waiting.elapsed() < std::time::Duration::from_secs(60), "waited a minute for {what}: {lines:?}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Waits until the test in this folder's run file has run for this many seconds, by its readings.
pub fn wait_until_tested(folder: &std::path::Path, secs: f64) {
    wait_for(folder, &format!("{secs} seconds of the test"), |lines| run_of(lines).test_secs().is_some_and(|tested| tested >= secs));
}

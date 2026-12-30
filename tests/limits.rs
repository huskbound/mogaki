//! The engine's time limits, each at its full length: a load that doesn't get ready, a load that goes silent, a load
//! that doesn't stop while the system ends the program, and a preparation that doesn't end. No variable shortens a
//! limit here, so each test takes as long as its limit. The loads are the pretend ones.

mod common;

use common::{mogaki, new_folder};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

struct Ended {
    code: i32,
    said: String,
    file: Vec<Value>,
}

impl Ended {
    /// The first line of this kind in the run file.
    fn line(&self, kind: &str) -> &Value {
        self.file.iter().find(|line| line["type"] == kind).unwrap_or_else(|| panic!("no {kind} in the run file:\n{}", self.said))
    }
}

/// Starts `mogaki <words>` with pretend loads that follow `fake`. Returns it and the folder of its run.
fn start(name: &str, words: &str, fake: &str) -> (Child, PathBuf) {
    let folder = new_folder(&format!("limits_{name}"));
    let engine = mogaki().args(words.split_whitespace()).arg("--runs").arg(&folder).env("STRESS_FAKE", fake).stdin(Stdio::null()).stdout(Stdio::piped()).spawn().unwrap();
    (engine, folder)
}

/// Waits until the program has ended by itself. If it is still running after `limit` seconds, it is ended and the
/// test fails: with a limit that doesn't work, the program would wait for ever.
fn ended(mut engine: Child, folder: &Path, limit: u64) -> Ended {
    let waiting = Instant::now();
    while engine.try_wait().unwrap().is_none() {
        if waiting.elapsed() > Duration::from_secs(limit) {
            engine.kill().unwrap();
            engine.wait().unwrap();
            panic!("the program was still running after {limit} seconds. The last line of its run file: {:?}", common::lines_so_far(folder).last());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = engine.wait_with_output().unwrap();
    Ended { code: out.status.code().unwrap_or(-1), said: String::from_utf8_lossy(&out.stdout).into_owned(), file: common::lines_so_far(folder) }
}

#[test]
fn a_load_that_is_not_ready_after_ninety_seconds_has_stopped_responding() {
    let (engine, folder) = start("not_ready", "xbar", "xbar=ready@1000");
    let r = ended(engine, &folder, 110 + common::LOG_WAIT_SECS);
    assert!(r.code == 1 && r.said.contains("Error in XBAR before the test began: it stopped responding.\n"), "{}: {}", r.code, r.said);
    assert_eq!(r.line("load_hung")["what"], "it wasn't ready after 90 seconds");
    let waited = r.line("load_hung")["t"].as_f64().unwrap() - r.line("load_start")["t"].as_f64().unwrap();
    assert!((90.0..93.0).contains(&waited), "it was given {waited} seconds");
}

#[test]
fn a_load_that_says_nothing_for_twenty_seconds_has_stopped_responding() {
    // No variable sets the time here. The load goes silent one second after its start.
    let (engine, folder) = start("silent", "xbar --for 40", "xbar=hang@1");
    let r = ended(engine, &folder, 70 + common::LOG_WAIT_SECS);
    assert!(r.code == 1 && r.said.contains("Error in XBAR after 0:2") && r.said.contains(": it stopped responding.\n"), "{}: {}", r.code, r.said);
    assert_eq!(r.line("load_hung")["what"], "it reported nothing for 20 seconds");
    let after = r.line("test_error")["after_secs"].as_f64().unwrap();
    assert!((20.5..24.0).contains(&after), "the error came {after} seconds into the test");
}

#[cfg(unix)]
#[test]
fn a_load_that_was_silent_when_the_system_ends_the_program_gets_three_seconds_to_stop() {
    // SYS has said nothing for four seconds when the system tells the program to end, as when the PC is shut down.
    // The system ends the program a few seconds after that, so the load gets three seconds and not twelve. It doesn't
    // stop, is ended by force, and counts as hung, since it was silent well before.
    let (engine, folder) = start("in_a_hurry", "combined", "sys=hang@0");
    common::wait_until_tested(&folder, 4.0);
    let told = Instant::now();
    unsafe { libc::kill(engine.id() as i32, libc::SIGTERM) };
    let r = ended(engine, &folder, 30);
    assert!((Duration::from_secs(3)..Duration::from_secs(7)).contains(&told.elapsed()), "the program ended {:?} after it was told to", told.elapsed());
    assert!(r.code == 1 && r.said.contains("Error in SYS after 0:0") && r.said.contains(": it stopped responding.\n"), "{}: {}", r.code, r.said);
    assert_eq!((r.line("load_killed")["load"].as_str(), r.line("test_error")["detail"].as_str()), (Some("sys"), Some("it didn't stop when asked")));
}

#[test]
#[ignore = "it takes three minutes"]
fn a_preparation_that_takes_more_than_three_minutes_leaves_video_out() {
    // The recording of the video references goes on and on. After 180 seconds it is ended, and the other loads run.
    let (engine, folder) = start("preparation", "combined --for 1", "video-ref=");
    let r = ended(engine, &folder, 215);
    assert!(r.code == 0 && r.said.contains("Video isn't running: it took too long to prepare.\n") && r.said.contains("No Errors Found\n  XBAR   0:01\n  SYS    0:01\n  Video  didn't run: it took too long to prepare\n"), "{}: {}", r.code, r.said);
    let left_out = r.line("load_left_out");
    assert_eq!((left_out["load"].as_str(), left_out["reason"].as_str(), left_out["detail"].as_str()), (Some("video"), Some("took_too_long"), Some("preparing the Video load took more than 180 seconds")));
    let waited = left_out["t"].as_f64().unwrap() - r.line("load_start")["t"].as_f64().unwrap();
    assert!((180.0..185.0).contains(&waited), "it was given {waited} seconds");
}

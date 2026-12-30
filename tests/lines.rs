//! The engine as the GUI starts it, `mogaki <test> --lines`: it prints the lines of the run file instead of text, and
//! stops the test when its input closes. The loads are the pretend ones.

mod common;

use common::{mogaki, new_folder};
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use mogaki::run::Run;
use mogaki::text::Outcome;

struct LinesRun {
    code: i32,
    /// What the engine printed, line by line.
    printed: Vec<String>,
    /// The lines of the run file.
    file: Vec<String>,
    took: Duration,
}

impl LinesRun {
    fn types(&self) -> Vec<String> {
        self.printed.iter().map(|line| serde_json::from_str::<Value>(line).expect("every printed line is JSON")["type"].as_str().unwrap_or("").to_string()).collect()
    }
}

/// Reads what the engine prints until it ends. With `close_after`, its input is closed when the test has run for that
/// many seconds, by the readings in what it prints, which is how the window stops a test. How long a start takes
/// differs from PC to PC. Without, the input stays open until the engine has ended.
fn read(child: &mut Child, close_after: Option<f64>) -> std::thread::JoinHandle<Vec<String>> {
    let (mut input, output) = (child.stdin.take(), child.stdout.take().unwrap());
    std::thread::spawn(move || {
        let (mut live, mut printed) = (Run::default(), Vec::new());
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            live.take_line(&line);
            if close_after.is_some_and(|secs| live.test_secs().is_some_and(|tested| tested >= secs)) {
                drop(input.take());
            }
            printed.push(line);
        }
        printed
    })
}

/// Runs `mogaki <test> --lines` with pretend loads that follow `fake`, and stops it as `read` says.
fn run(name: &str, test: &str, fake: &str, close_after: Option<f64>, runs_dir: Option<PathBuf>) -> LinesRun {
    let folder = runs_dir.unwrap_or_else(|| new_folder(&format!("lines_{name}")));
    let started = Instant::now();
    let mut child = mogaki().args(test.split_whitespace()).args(["--lines", "--runs"]).arg(&folder).env("STRESS_FAKE", fake)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("the program starts");
    let reader = read(&mut child, close_after);
    let status = end_of(&mut child);
    finish(status.code(), reader.join().unwrap(), &folder, started)
}

/// Waits for the program to end. If it doesn't, the test that called this fails.
#[track_caller]
fn end_of(child: &mut Child) -> ExitStatus {
    let waiting = Instant::now();
    loop {
        match child.try_wait().unwrap() {
            Some(status) => return status,
            // After a driver error the program waits up to 25 seconds for the Windows log.
            None if waiting.elapsed() > Duration::from_secs(45) => {
                let _ = child.kill();
                panic!("the program should have ended");
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn finish(code: Option<i32>, printed: Vec<String>, folder: &PathBuf, started: Instant) -> LinesRun {
    let newest = std::fs::read_dir(folder).ok().and_then(|entries| entries.filter_map(|e| Some(e.ok()?.path())).max());
    let file = newest.map(|path| std::fs::read_to_string(path).unwrap().lines().map(str::to_string).collect()).unwrap_or_default();
    LinesRun { code: code.unwrap_or(-1), printed, file, took: started.elapsed() }
}

#[test]
fn it_prints_the_lines_of_the_run_file_and_stops_when_its_input_closes() {
    let r = run("clean", "combined", "xbar=", Some(1.5), None);
    assert_eq!(r.code, 0, "{:?}", r.printed);
    assert!(r.took < Duration::from_secs(8), "it stopped soon after its input closed, not after {:?}", r.took);
    // The first line says where the file is. The others are the file's lines.
    let first: Value = serde_json::from_str(&r.printed[0]).unwrap();
    assert_eq!(first["type"], "run_file");
    assert!(first["path"].as_str().unwrap().ends_with("_combined.jsonl"), "{first}");
    assert_eq!(r.printed[1..], r.file[..]);
    assert_eq!(r.types().last().map(String::as_str), Some("run_end"));

    // Read one at a time, as the window does.
    let mut live = Run::default();
    for (i, line) in r.printed.iter().enumerate() {
        assert!(!live.ended(), "the run ended before line {i}");
        live.take_line(line);
    }
    assert_eq!(live.path.as_deref().map(|p| p.display().to_string()), first["path"].as_str().map(str::to_string));
    assert_eq!((live.test.as_str(), live.loads.len(), live.status().as_str()), ("combined", 3, ""));
    let outcome = live.outcome.expect("the run ended");
    assert!(outcome.text().starts_with("No Errors Found\n  XBAR   0:0"), "{}", outcome.text());
    assert!(live.test_began.is_some() && live.series.len() >= 3, "{} readings", live.series.len());
}

#[test]
fn an_error_is_printed_before_the_loads_are_stopped_and_the_run_ends() {
    let r = run("error", "combined", "sys=error@0.5", None, None);
    assert_eq!(r.code, 1, "{:?}", r.printed);
    let types = r.types();
    let at = |kind: &str| types.iter().position(|t| t == kind).unwrap_or_else(|| panic!("no {kind} line in {types:?}"));
    assert!(at("error") < at("test_error") && at("test_error") < at("run_end"), "{types:?}");
    assert_eq!(r.printed[1..], r.file[..]);

    let mut live = Run::default();
    r.printed[..=at("test_error")].iter().for_each(|line| live.take_line(line));
    assert!(!live.ended());
    let error = live.error.clone().expect("the error is known");
    assert!(error.text().starts_with("Error in SYS after 0:0") && error.text().ends_with(": wrong data."), "{}", error.text());
    assert_eq!(live.status(), "Stopping ...");
    r.printed[at("test_error") + 1..].iter().for_each(|line| live.take_line(line));
    assert_eq!(live.outcome, Some(error));
    assert_eq!((live.marks.len(), live.marks[0].kind), (1, mogaki::text::ErrorKind::WrongData));
}

#[test]
fn every_kind_of_end_reads_the_same_live_and_from_the_file() {
    for (name, test, fake, close_after, code) in [
        ("driver", "xbar", "xbar=driver@0.5", None, 1),
        ("crash", "video", "video=crash@0.5", None, 1),
        ("left_out", "combined", "sys=unavailable", Some(1.0), 0),
        ("nothing", "xbar", "xbar=unavailable", None, 2),
        ("stuck", "combined", "video=stuck@0.2", Some(2.5), 0),
        ("counted", "core --keep-going", "core=counted@0.3,counted@0.6", Some(1.5), 3),
        // A test that is to stop at the first error does so whichever way a load reports wrong data.
        ("counted_and_stopped", "core", "core=counted@0.3,counted@0.6", None, 1),
        // The window starts a test this way when "Stop on error" is off.
        ("kept_going", "sys --keep-going", "sys=error@0.3,error@0.6", Some(1.5), 3),
        ("no_reference", "combined", "video-ref=unreproducible@0.1", Some(1.0), 0),
    ] {
        let r = run(name, test, fake, close_after, None);
        assert_eq!(r.code, code, "{name}: {:?}", r.printed);
        let mut live = Run::default();
        r.printed.iter().for_each(|line| live.take_line(line));
        let saved = Run::from_file(live.path.as_ref().expect("the run file's place was printed")).unwrap();
        let outcome = live.outcome.clone().unwrap_or_else(|| panic!("{name}: the run didn't end: {:?}", r.printed));
        assert_eq!(Some(&outcome), saved.outcome.as_ref(), "{name}");
        assert_eq!(outcome.exit_code(), code, "{name}: {}", outcome.text());
        if let Outcome::Error { detail, .. } = &outcome {
            assert!(!detail.is_empty(), "{name}: {}", outcome.text());
        }
    }
}

/// PowerShell reads what a program prints in a code page of the system's language. A line that has only ASCII arrives
/// there as it was printed.
#[test]
fn what_is_printed_as_json_is_ascii_whatever_the_folders_are_called() {
    // Beside letters outside English, a character that JSON writes as a pair.
    for (name, written) in [("Jörg", "J\\u00f6rg"), ("太郎 𠮷", "\\u592a\\u90ce \\ud842\\udfb7")] {
        let runs = new_folder("lines_ascii").join(name);
        let printed = |command: &mut std::process::Command| {
            let out = command.output().unwrap();
            assert!(out.stdout.is_ascii(), "{name}: {}", String::from_utf8_lossy(&out.stdout));
            String::from_utf8(out.stdout).unwrap().lines().map(str::to_string).collect::<Vec<_>>()
        };
        let value = |line: &str| serde_json::from_str::<Value>(line).unwrap_or_else(|e| panic!("not JSON ({e}): {line}"));
        // The value of a variable is in the run's first line.
        let lines = printed(mogaki().args(["xbar", "--lines", "--for", "1", "--runs"]).arg(&runs).env("STRESS_FAKE", "xbar=").env("STRESS_CORE_PICTURE", format!("{name}.ppm")));
        let file = std::fs::read_dir(&runs).unwrap().next().expect("a run file").unwrap().path();
        assert!(lines[0].contains(&format!("{written}/")) || cfg!(windows), "{}", lines[0]);
        assert_eq!((value(&lines[0])["type"].as_str(), value(&lines[0])["path"].as_str()), (Some("run_file"), file.to_str()), "{}", lines[0]);
        // The run file itself has the characters as they are, and says the same.
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains(&format!("{name}.ppm")) && lines[1].contains(&format!("{written}.ppm")), "{saved}");
        assert_eq!(lines[1..].iter().map(|line| value(line)).collect::<Vec<_>>(), saved.lines().map(value).collect::<Vec<_>>());

        let shown = printed(mogaki().args(["show", "--lines"]).arg(&file));
        assert_eq!(value(&shown[0])["path"].as_str(), file.to_str(), "{shown:?}");
        assert_eq!(printed(mogaki().args(["runs", "--lines", "--runs"]).arg(&runs)), shown);
        // A run that can't be saved, since the file is in the way of its folder.
        let lines = printed(mogaki().args(["xbar", "--lines", "--for", "1", "--runs"]).arg(&file).env("STRESS_FAKE", "xbar="));
        assert_eq!((value(&lines[0])["type"].as_str(), value(&lines[0])["folder"].as_str()), (Some("not_saved"), file.to_str()), "{}", lines[0]);
    }
}

#[test]
fn a_run_that_cannot_be_saved_says_so_and_runs() {
    // A file is where the folder for the runs should be.
    let blocker = new_folder("lines_blocker").join("file");
    std::fs::write(&blocker, "in the way").unwrap();
    let mut child = mogaki().args(["xbar", "--lines", "--runs"]).arg(blocker.join("runs")).env("STRESS_FAKE", "xbar=")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let reader = read(&mut child, Some(0.5));
    assert_eq!(end_of(&mut child).code(), Some(0));
    let mut live = Run::default();
    reader.join().unwrap().iter().for_each(|line| live.take_line(line));
    let _ = std::fs::remove_file(&blocker);
    // The folder that the run couldn't be saved in, without the system's message.
    assert_eq!(live.not_saved.as_deref().map(std::path::Path::new), Some(blocker.join("runs").as_path()), "{:?}", live.not_saved);
    assert!(live.path.is_none());
    assert!(live.outcome.is_some_and(|outcome| outcome.headline() == "No Errors Found"));
}

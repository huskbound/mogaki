//! Every result that the engine can report, produced with pretend loads (`src/loads/fake.rs`).

mod common;

use common::{mogaki, new_folder};

struct Run {
    code: i32,
    output: String,
    /// The lines of the run file.
    file: Vec<serde_json::Value>,
}

/// Runs `mogaki <test> --for <stop_after>` with pretend loads that follow `fake`. `test` is the test's name, with
/// `--keep-going` for a test that goes on after an error.
fn run(name: &str, test: &str, fake: &str, stop_after: &str, extra_env: &[(&str, &str)]) -> Run {
    let folder = new_folder(name);
    let mut command = mogaki();
    command.args(test.split_whitespace()).args(["--for", stop_after, "--runs"]).arg(&folder).env("STRESS_FAKE", fake);
    for (name, value) in extra_env {
        command.env(name, value);
    }
    let out = command.output().expect("the program starts");
    let newest = std::fs::read_dir(&folder).ok().and_then(|entries| entries.filter_map(|e| Some(e.ok()?.path())).max());
    let file = newest.as_ref().map(|path| std::fs::read_to_string(path).unwrap().lines().map(|l| serde_json::from_str(l).expect("every line is JSON")).collect()).unwrap_or_default();
    let run = Run { code: out.status.code().unwrap_or(-1), output: String::from_utf8_lossy(&out.stdout).into_owned(), file };
    // Read back from its file, the run gives the text that was printed and the same exit code. The window shows live
    // and saved runs this way.
    let read_back = mogaki::run::Run::from_file(&newest.expect("a run file")).unwrap();
    let outcome = read_back.outcome.expect("a run that was read to its end has an outcome");
    assert!(run.output.contains(&format!("\n{}\n", outcome.text())), "read back from the run file:\n{}\nprinted:\n{}", outcome.text(), run.output);
    assert_eq!(outcome.exit_code(), run.code, "{}", run.output);
    run
}

/// For runs that end without a stop. If one doesn't, it is stopped after half a minute.
const NEVER: &str = "30";

/// The setting that gives a run the tests' stand-in for the driver's libraries in place of the PC's own. Its sensors
/// answer at once and with the same values on every PC.
#[cfg(target_os = "linux")]
fn stand_in() -> (&'static str, &'static str) {
    ("LD_LIBRARY_PATH", common::standin().to_str().unwrap())
}

/// These settings for a run, and where there is one, the stand-in with them. A test that looks at every reading of
/// a short run needs sensors that answer at once: a card's first reading can take longer than the run.
fn with_quick_sensors<'a>(settings: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    #[allow(unused_mut)]
    let mut settings = settings.to_vec();
    #[cfg(target_os = "linux")]
    settings.push(stand_in());
    settings
}

impl Run {
    fn end(&self) -> &serde_json::Value {
        self.file.last().expect("a run file with lines")
    }
}

#[test]
fn a_stopped_test_reports_no_errors_and_how_long_each_load_ran() {
    let r = run("clean", "combined", "xbar=", "2", &[]);
    assert_eq!(r.code, 0, "{}", r.output);
    assert!(r.output.contains("Running XBAR + SYS + Video. Ctrl+C stops."), "{}", r.output);
    assert!(r.output.contains("No Errors Found\n  XBAR   0:02\n  SYS    0:02\n  Video  0:02\n"), "{}", r.output);
    assert_eq!((r.file[0]["type"].as_str(), r.file[0]["test"].as_str()), (Some("run_start"), Some("combined")));
    let start = r.file.iter().find(|l| l["type"] == "test_start").expect("the test's start is in the run file");
    assert_eq!(start["loads"], serde_json::json!(["xbar", "sys", "video"]));
    assert_eq!(r.end()["result"], "no_errors");
}

#[test]
fn each_test_runs_its_own_loads() {
    for (test, loads) in [("combined", "Running XBAR + SYS + Video."), ("xbar", "Running XBAR."), ("sys", "Running SYS."), ("video", "Running Video."), ("core", "Running Core.")] {
        let r = run(&format!("loads_{test}"), test, "xbar=", "1", &[]);
        assert_eq!(r.code, 0, "{}", r.output);
        assert!(r.output.contains(loads), "{}", r.output);
    }
}

#[test]
fn a_status_line_has_each_loads_speed_and_the_end_has_them_too() {
    let r = run("status", "combined", "xbar=", "10.6", &[]);
    assert!(r.output.contains("  0:10   XBAR 4,000 GB/s   SYS 150.0 GB/s   Video 170 fps"), "{}", r.output);
    assert_eq!(r.file.iter().find(|l| l["type"] == "test_end").unwrap()["speeds"], serde_json::json!({"xbar": 4000.0, "sys": 150.0, "video": 170.0}));
    // With a card in the PC, the output names the card and its driver.
    if let (Some(gpu), Some(driver)) = (r.file[0]["gpu"].as_str().filter(|gpu| gpu.contains("NVIDIA")), r.file[0]["driver"].as_str()) {
        assert!(r.output.contains(&format!("\n{gpu}, driver {driver}\n")), "{}", r.output);
    }
}

#[test]
fn a_part_of_a_load_is_in_the_run_file_before_the_load_goes_on() {
    // The pretend load reports wrong data if the engine doesn't answer its announcement, or answers before the line
    // is in the run file.
    let r = run("segment", "core", "core=segment@0.2", "2", &[]);
    assert_eq!(r.code, 0, "{}", r.output);
    assert!(r.output.contains("No Errors Found\n  Core   0:02\n"), "{}", r.output);
    let segment = r.file.iter().find(|l| l["type"] == "segment").expect("the segment is in the run file");
    assert_eq!((segment["load"].as_str(), segment["kind"].as_str(), segment["seed"].as_u64()), (Some("core"), Some("pretend"), Some(7)));
    assert_eq!(r.end()["result"], "no_errors");
}

#[test]
fn wrong_data_is_an_error_that_names_the_load() {
    let r = run("wrong_data", "combined", "sys=error@1", NEVER, &[]);
    assert_eq!(r.code, 1, "{}", r.output);
    assert!(r.output.contains("Error in SYS after 0:01: wrong data.\n"), "{}", r.output);
    assert_eq!((r.end()["result"].as_str(), r.end()["load"].as_str(), r.end()["kind"].as_str()), (Some("error"), Some("sys"), Some("wrong_data")));
    // The load's details are in the run file, not in the printed text.
    let error = r.file.iter().find(|l| l["type"] == "error").expect("the error is in the run file");
    assert_eq!((error["what"].as_str(), &error["details"][0]["bits"][0]), (Some("3 pretend errors"), &serde_json::json!(100)));
    assert_eq!(r.file.iter().find(|l| l["type"] == "test_error").expect("the test's error is in the run file")["detail"], "3 pretend errors");
    assert!(!r.output.contains("pretend"), "{}", r.output);
}

#[test]
fn wrong_data_a_load_goes_on_after_is_counted() {
    // The Core load sends such a report only in a test that is not to stop on error.
    let r = run("counted", "core --keep-going", "core=counted@0.5,counted@1", "2", &[]);
    assert_eq!(r.code, 3, "{}", r.output);
    assert_eq!(r.output.matches("  Core: wrong data.\n").count(), 1, "{}", r.output);
    assert!(r.output.contains("Errors in Core: wrong data 2 times in 0:02.\n") && !r.output.contains("pretend"), "{}", r.output);
    assert!(r.file.iter().filter(|l| l["type"] == "counted").all(|l| l["what"] == "a pretend wrong frame"));
    assert!(!r.output.contains("No Errors Found"), "{}", r.output);
    assert_eq!(r.file.iter().filter(|l| l["type"] == "counted").count(), 2);
    assert_eq!((r.end()["result"].as_str(), r.end()["counted"]["core"].as_u64()), (Some("errors_counted"), Some(2)));

    // A driver error after that still ends the run as an error, which names what was counted.
    let r = run("counted_then_driver", "core --keep-going", "core=counted@0.5,driver@1", NEVER, &[]);
    assert!(r.code == 1 && r.output.contains(": the driver reported an error.\nErrors in Core: wrong data once in 0:01.\n"), "{}", r.output);
    assert_eq!(r.end()["kind"], "driver_error");
}

#[test]
fn a_test_that_is_not_to_stop_on_error_counts_wrong_data_and_goes_on() {
    // This holds for every load. Here SYS reports twice, in the combined test.
    let r = run("keep_going", "combined --keep-going", "sys=error@0.5,error@1", "2", &[]);
    assert_eq!(r.code, 3, "{}", r.output);
    // Reported once while the test runs, and counted at the end.
    assert_eq!(r.output.matches("  SYS: wrong data.\n").count(), 1, "{}", r.output);
    assert!(r.output.contains("Errors in SYS: wrong data 2 times in 0:02.\n") && !r.output.contains("Error in") && !r.output.contains("pretend"), "{}", r.output);
    assert_eq!(r.file[0]["stop_on_error"], false);
    let counted: Vec<_> = r.file.iter().filter(|l| l["type"] == "counted").collect();
    assert_eq!((counted.len(), counted[0]["load"].as_str(), counted[0]["what"].as_str()), (2, Some("sys"), Some("3 pretend errors")));
    assert!(!r.file.iter().any(|l| l["type"] == "error" || l["type"] == "test_error"));
    assert_eq!((r.end()["result"].as_str(), r.end()["counted"]["sys"].as_u64()), (Some("errors_counted"), Some(2)));

    // The option can also stand before the test's name. Both loads with wrong data are named.
    let r = run("keep_going_two", "--keep-going combined", "xbar=error@0.5;video=error@0.6,error@1", "2", &[]);
    assert_eq!(r.code, 3, "{}", r.output);
    assert!(r.output.contains("Errors in XBAR: wrong data once in 0:02.\nErrors in Video: wrong data 2 times in 0:02.\n"), "{}", r.output);

    // Without the option the test ends at the first error. The run file has the setting.
    let r = run("keep_going_not", "combined", "sys=error@0.5,error@1", NEVER, &[]);
    assert_eq!((r.code, &r.file[0]["stop_on_error"]), (1, &serde_json::json!(true)), "{}", r.output);

    // A driver error always ends the test, also after wrong data that was counted.
    let r = run("keep_going_driver", "xbar --keep-going", "xbar=error@0.3,driver@0.8", NEVER, &[]);
    assert_eq!((r.code, r.end()["kind"].as_str()), (1, Some("driver_error")), "{}", r.output);
    assert_eq!(r.file.iter().filter(|l| l["type"] == "counted").count(), 1);
    // So does a load that crashes.
    let r = run("keep_going_crash", "video --keep-going", "video=crash@0.5", NEVER, &[]);
    assert_eq!((r.code, r.end()["kind"].as_str()), (1, Some("crashed")), "{}", r.output);
}

#[test]
fn a_driver_error_is_an_error() {
    // Not at a full second: while other tests run, reading the sensors can take half a second, and the error is
    // noticed after that.
    let r = run("driver_error", "xbar", "xbar=driver@0.6", NEVER, &[]);
    assert_eq!(r.code, 1, "{}", r.output);
    assert!(r.output.contains("Error in XBAR after 0:01: the driver reported an error.\n") && !r.output.contains("pretend"), "{}", r.output);
    assert_eq!(r.end()["kind"], "driver_error");
    assert_eq!(r.file.iter().find(|l| l["type"] == "test_error").expect("the test's error is in the run file")["detail"], "pretend driver error");
}

#[test]
fn a_load_that_dies_is_an_error() {
    let r = run("crash", "video", "video=crash@0.5", NEVER, &[]);
    assert_eq!(r.code, 1, "{}", r.output);
    assert!(r.output.contains("Error in Video after 0:0") && r.output.contains(": it ended unexpectedly.\n"), "{}", r.output);
    assert_eq!(r.end()["kind"], "crashed");
    // The exit code of the crashed load is in the run file.
    assert!(r.file.iter().find(|l| l["type"] == "test_error").expect("the test's error is in the run file")["detail"].as_str().is_some_and(|detail| detail.contains("101")));
}

#[test]
fn what_a_load_says_of_its_own_end_is_in_the_run_file() {
    let r = run("panic", "sys", "sys=panic@0.5", NEVER, &[]);
    assert_eq!((r.code, r.end()["kind"].as_str()), (1, Some("crashed")), "{}", r.output);
    assert!(!r.output.contains("pretend mistake"), "it isn't for the screen: {}", r.output);
    let printed = r.file.iter().find(|l| l["type"] == "load_end").expect("the load's end")["printed"].to_string();
    assert!(printed.contains("a pretend mistake in the load") && printed.contains("fake.rs:"), "{printed}");
    // A load that ends normally has printed nothing.
    let r = run("no_panic", "sys", "sys=", "1", &[]);
    assert!(r.file.iter().filter(|l| l["type"] == "load_end").all(|l| l.get("printed").is_none()), "{:?}", r.file);
}

#[test]
fn a_load_that_goes_silent_is_an_error() {
    let r = run("hang", "sys", "sys=hang@0.5", NEVER, &[("STRESS_HANG_SECS", "1")]);
    assert_eq!(r.code, 1, "{}", r.output);
    assert!(r.output.contains("Error in SYS after 0:0") && r.output.contains(": it stopped responding.\n"), "{}", r.output);
    assert_eq!(r.end()["kind"], "hung");
    assert_eq!(r.file.iter().find(|l| l["type"] == "test_error").expect("the test's error is in the run file")["detail"], "it reported nothing for 1 seconds");
}

#[test]
fn a_load_that_cannot_run_is_left_out_and_the_others_run() {
    // This holds for each of the loads: none depends on another.
    for (missing, name, line) in [("xbar", "XBAR", "XBAR   didn't run"), ("sys", "SYS", "SYS    didn't run"), ("video", "Video", "Video  didn't run")] {
        let r = run(&format!("without_{missing}"), "combined", &format!("{missing}=unavailable"), "1", &[]);
        assert_eq!(r.code, 0, "{}", r.output);
        assert!(r.output.contains(&format!("{name} isn't running: it couldn't start.\n")) && r.output.contains(&format!("{line}: it couldn't start\n")), "{}", r.output);
        // The run file has the name of the reason and the load's full message.
        let left_out = r.file.iter().find(|l| l["type"] == "load_left_out").expect("the run file says which load was left out");
        assert_eq!((left_out["load"].as_str(), left_out["reason"].as_str(), left_out["detail"].as_str()), (Some(missing), Some("could_not_start"), Some("the pretend load was told it can't run here")));
        assert!(!r.output.contains("pretend"), "{}", r.output);
        assert!(r.output.contains("No Errors Found") && r.output.contains(line), "{}", r.output);
        assert_eq!(r.output.matches("0:01").count(), 2, "the other two loads ran:\n{}", r.output);
        assert_eq!(r.end()["left_out"], serde_json::json!([missing]));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_run_file_has_the_cards_memory_as_the_driver_gives_it() {
    // The stand-in card has 16 GiB of memory, of which 4 GiB are in use.
    let r = run("card_memory_known", "xbar", "xbar=", "1", &[stand_in()]);
    assert!(r.output.contains("Stand-in card, driver 1.0\n"), "{}", r.output);
    assert_eq!(r.file[0]["card_memory_mib"], 16384, "{}", r.file[0]);
    let samples: Vec<_> = r.file.iter().filter(|l| l["type"] == "sample").collect();
    assert!(samples.len() >= 2 && samples.iter().all(|s| s["memory_used_mib"] == 4096), "{samples:?}");
}

#[test]
fn a_run_file_has_the_cards_memory_where_the_card_says_it() {
    // The loads are pretend ones, but the sensors are the PC's own. Without an NVIDIA card there is nothing to check.
    let r = run("card_memory", "xbar", "xbar=", "1", &[]);
    let samples: Vec<_> = r.file.iter().filter(|l| l["type"] == "sample").collect();
    assert!(samples.len() >= 2, "{:?}", r.file);
    // A reading that the card was slow to give is missing as a whole, which is no fault.
    let used: Vec<_> = samples.iter().filter_map(|s| s.get("memory_used_mib")).collect();
    match r.file[0].get("card_memory_mib").and_then(|mib| mib.as_u64()) {
        Some(total) => assert!(used.iter().all(|used| used.as_u64().is_some_and(|used| used <= total)), "{samples:?}"),
        None => assert!(used.is_empty(), "{samples:?}"),
    }
}

#[test]
fn a_load_that_has_to_stop_later_does_not_end_the_test() {
    // For example, the driver is out of memory because another program took it.
    let r = run("stops_later", "combined", "sys=unavailable@0.5", "2", &[]);
    assert_eq!(r.code, 0, "{}", r.output);
    assert!(r.output.contains("SYS isn't running") && r.output.contains("XBAR   0:02") && r.output.contains("Video  0:02"), "{}", r.output);
    // "Out of memory" from the driver isn't a driver error: the load is left out for that reason.
    let r = run("out_of_memory", "combined", "sys=shortage@1.2", "2", &[]);
    assert_eq!(r.code, 0, "{}", r.output);
    assert!(r.output.contains("SYS isn't running: out of memory.\n") && r.output.contains("SYS    0:01, then stopped: out of memory\n"), "{}", r.output);
    assert_eq!(r.file.iter().find(|l| l["type"] == "load_left_out").expect("left out")["detail"], "pretend CUDA_ERROR_OUT_OF_MEMORY");
    // If it is the only load, the test ends.
    let r = run("stops_later_alone", "sys", "sys=unavailable@0.2", NEVER, &[]);
    assert_eq!(r.code, 2, "{}", r.output);
    assert!(r.output.contains("Nothing Ran\n  SYS    didn't run"), "{}", r.output);
}

#[test]
fn a_video_session_that_never_starts_is_retried_then_left_out() {
    let r = run("stuck", "combined", "video=stuck@0.2", "3", &[]);
    assert_eq!(r.code, 0, "{}", r.output);
    assert_eq!(r.output.matches("  Video: the driver didn't answer. Starting it again.\n").count(), 2, "{}", r.output);
    assert!(r.output.contains("Video isn't running: the driver didn't answer.\n") && r.output.contains("Video  0:01, then stopped: the driver didn't answer\n"), "{}", r.output);
    assert_eq!(r.file.iter().filter(|l| l["type"] == "load_stuck" && l["what"] == "the pretend driver isn't answering").count(), 3);
    let left_out = r.file.iter().find(|l| l["type"] == "load_left_out").expect("left out");
    assert_eq!((left_out["reason"].as_str(), left_out["detail"].as_str()), (Some("not_answering"), Some("the pretend driver isn't answering, 3 times in a row")));
    assert!(r.output.contains("XBAR   0:03") && r.output.contains("SYS    0:03"), "{}", r.output);
    // A load that had worked for a while is also restarted only a limited number of times.
    let r = run("stuck_later", "combined", "video=stuck@0.5", "3", &[]);
    assert_eq!((r.code, r.output.matches("Starting it again.").count()), (0, 2), "{}", r.output);
}

#[test]
fn video_references_that_disagree_leave_video_out() {
    let r = run("unreproducible", "combined", "video-ref=unreproducible@0.1", "1", &[]);
    assert_eq!(r.code, 0, "{}", r.output);
    assert!(r.output.contains("Preparing the test ...\n") && r.output.contains("Video isn't running: its output wasn't repeatable.\n") && r.output.contains("Running XBAR + SYS."), "{}", r.output);
    let left_out = r.file.iter().find(|l| l["type"] == "load_left_out").expect("left out");
    assert_eq!((left_out["reason"].as_str(), left_out["detail"].as_str()), (Some("not_repeatable"), Some("two pretend recordings disagreed")));
    // The video load itself never started.
    assert!(!r.file.iter().any(|l| l["type"] == "load_start" && l["load"] == "video"));
}

#[test]
fn the_xbar_and_sys_clocks_are_in_the_run_file_where_they_can_be_measured() {
    // Made up here (STRESS_CLOCKS=fake), because the library that measures them comes with the Windows driver.
    let r = run("clocks", "xbar", "xbar=", "1.5", &with_quick_sensors(&[("STRESS_CLOCKS", "fake")]));
    assert_eq!(r.file[0]["clocks"], serde_json::json!(["xbar", "sys"]));
    assert!(!r.file.iter().any(|l| l["type"] == "clock_not_read"));
    let samples: Vec<_> = r.file.iter().filter(|l| l["type"] == "sample").collect();
    let within = |sample: &serde_json::Value, key: &str, middle: f64| sample[key].as_f64().is_some_and(|mhz| (mhz - middle).abs() <= 20.0);
    assert!(samples.len() >= 3 && samples.iter().all(|s| within(s, "xbar_mhz", 2700.0) && within(s, "sys_mhz", 2750.0)), "{samples:?}");

    // Where they can't be measured the test still runs, and the run file says why they are missing.
    let r = run("no_clocks", "xbar", "xbar=", "1", &[("STRESS_CLOCKS", "off")]);
    assert_eq!((r.code, &r.file[0]["clocks"]), (0, &serde_json::json!([])), "{}", r.output);
    let why: Vec<_> = r.file.iter().filter(|l| l["type"] == "clock_not_read").map(|l| (l["clock"].as_str().unwrap(), l["why"].as_str().unwrap())).collect();
    assert_eq!(why, [("xbar", "STRESS_CLOCKS=off"), ("sys", "STRESS_CLOCKS=off")]);
    let samples: Vec<_> = r.file.iter().filter(|l| l["type"] == "sample").collect();
    assert!(samples.len() >= 2 && samples.iter().all(|s| s.get("xbar_mhz").is_none() && s.get("sys_mhz").is_none()), "{samples:?}");
    // The printed text names the variable, like any that is set, and says nothing else about the clocks.
    assert!(r.output.contains("No Errors Found\n  XBAR   0:01\nModified test: STRESS_FAKE, STRESS_CLOCKS\n") && !r.output.contains("STRESS_CLOCKS=off"), "{}", r.output);
}

#[test]
fn when_no_load_can_run_nothing_ran() {
    let r = run("nothing", "xbar", "xbar=unavailable", NEVER, &[]);
    assert_eq!(r.code, 2, "{}", r.output);
    assert!(r.output.contains("Nothing Ran\n  XBAR   didn't run: it couldn't start\n"), "{}", r.output);
    assert_eq!(r.end()["result"], "nothing_ran");
}

#[test]
fn an_unfinished_run_is_reported_once() {
    let folder = new_folder("unfinished");
    let old = "{\"t\":0.0,\"type\":\"run_start\",\"test\":\"combined\"}\n{\"t\":30.0,\"type\":\"test_start\"}\n{\"t\":5030.0,\"type\":\"sample\"}\n";
    std::fs::write(folder.join("run_20000101_000000_combined.jsonl"), old).unwrap();
    let go = || {
        let out = mogaki().args(["xbar", "--for", "1", "--runs"]).arg(&folder).env("STRESS_FAKE", "xbar=").output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let first = go();
    assert!(first.contains("The last run (combined) didn't finish: "), "{first}");
    // The old file sorts before the new ones, so a second start looks at the run that just finished.
    assert!(!go().contains("didn't finish"));
}

#[test]
fn bad_command_lines_show_help() {
    for args in [&["nonsense"][..], &["xbar", "180"], &["combined", "--nonsense", "5"]] {
        // Pretend loads, so that the card isn't loaded if one of these is accepted after all.
        let out = mogaki().args(args).env("STRESS_FAKE", "1").output().unwrap();
        assert_eq!(out.status.code(), Some(64), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("mogaki combined"), "{args:?}");
    }
}

#[test]
fn the_recording_of_the_video_references_is_not_the_video_loads_speed() {
    // The recording takes a second here. It reports how far it is, as a load reports its speed.
    let r = run("recording_speed", "combined", "video-ref=done@1", "1", &[]);
    let start = r.file.iter().position(|l| l["type"] == "test_start").expect("the test's start");
    let before: Vec<_> = r.file[..start].iter().filter(|l| l["type"] == "sample").collect();
    assert!(!before.is_empty() && before.iter().all(|s| s.get("video_fps").is_none()), "{before:?}");
    // Once the Video load runs, the readings have its speed.
    assert!(r.file[start..].iter().any(|l| l["type"] == "sample" && l["video_fps"] == 170.0), "{:?}", r.file);
}

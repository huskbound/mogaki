//! The program on the command line, the way a script or another program uses it: a test of a set length, the list of
//! saved runs, one run shown again, and the message for a command line that isn't understood. The loads are the
//! pretend ones.

mod common;

use common::{mogaki, AN_ERROR, NO_ERRORS, START};
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Output, Stdio};
use std::time::{Duration, Instant};

fn folder(name: &str) -> PathBuf {
    common::new_folder(&format!("command_{name}"))
}

fn printed(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn json(line: &str) -> Value {
    serde_json::from_str(line).unwrap_or_else(|e| panic!("not JSON ({e}): {line}"))
}

/// The newest run file in the folder.
fn newest(folder: &PathBuf) -> PathBuf {
    std::fs::read_dir(folder).unwrap().filter_map(|entry| Some(entry.ok()?.path())).max().expect("a run file")
}

/// Run files get shared, and the path of the folder for temporary files contains the user's name.
#[test]
fn a_run_file_does_not_say_where_the_temporary_files_go() {
    let runs = folder("no_temporary_files");
    // A file is in the way, so the folder can't be created.
    let blocker = runs.join("someone");
    std::fs::write(&blocker, "in the way").unwrap();
    let mut test = mogaki();
    for name in ["TMPDIR", "TMP", "TEMP"] {
        test.env(name, blocker.join("Temp"));
    }
    let saved = runs.join("runs");
    let out = test.args(["combined", "--for", "1", "--runs"]).arg(&saved).env("STRESS_FAKE", "xbar=").env("STRESS_CLOCKS", "off").stdin(Stdio::null()).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let file = std::fs::read_to_string(newest(&saved)).unwrap();
    let left_out = file.lines().map(json).find(|line| line["type"] == "load_left_out").expect("Video can't run without the folder");
    assert_eq!((left_out["load"].as_str(), left_out["reason"].as_str()), (Some("video"), Some("could_not_start")), "{left_out}");
    assert!(left_out["detail"].as_str().unwrap().starts_with("couldn't create a folder for temporary files ("), "{left_out}");
    assert!(!file.contains("someone"), "{file}");
}

#[test]
fn a_test_of_a_set_length_runs_that_long_with_no_input() {
    // Programs that start another one often give it no input.
    let runs = folder("set_length");
    let started = Instant::now();
    let out = mogaki().args(["xbar", "--lines", "--for", "1.5", "--runs"]).arg(&runs).env("STRESS_FAKE", "xbar=").stdin(Stdio::null()).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    assert!(started.elapsed() >= Duration::from_millis(1500), "it ran {:?}", started.elapsed());
    let lines: Vec<Value> = printed(&out).lines().map(json).collect();
    let end = lines.last().expect("lines");
    assert_eq!((end["type"].as_str(), end["result"].as_str()), (Some("run_end"), Some("no_errors")), "{end}");
    assert!(end["tested_secs"]["xbar"].as_f64().unwrap() >= 1.0, "{end}");

    // The text is the same as for a test that was stopped by hand.
    let out = mogaki().args(["xbar", "--for", "1", "--runs"]).arg(&runs).env("STRESS_FAKE", "xbar=").stdin(Stdio::null()).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    assert!(printed(&out).contains("\nNo Errors Found\n  XBAR   0:01\nModified test: STRESS_FAKE\nSaved to "), "{}", printed(&out));

    // Without a set length, `--lines` is for a program that stops the test by closing its input, as the window does.
    // With no input the test stops as soon as it has started.
    let started = Instant::now();
    let out = mogaki().args(["xbar", "--lines", "--runs"]).arg(&runs).env("STRESS_FAKE", "xbar=").stdin(Stdio::null()).output().unwrap();
    assert!(started.elapsed() < Duration::from_secs(5), "it ran {:?}", started.elapsed());
    assert_eq!(printed(&out).lines().map(json).next_back().unwrap()["type"], "run_end");
}

#[test]
fn the_saved_runs_are_listed_newest_first() {
    let runs = folder("listed");
    let out = mogaki().args(["runs", "--runs"]).arg(&runs).output().unwrap();
    assert_eq!((printed(&out), out.status.code()), (format!("No runs in {}\n", runs.display()), Some(0)));

    // This one has no XBAR and SYS clocks.
    std::fs::write(runs.join("run_20261219_100000_combined.jsonl"), format!("{START}{NO_ERRORS}")).unwrap();
    let measured = START.replace("\"limit\":0", "\"limit\":0,\"xbar_mhz\":2710.0,\"sys_mhz\":2790.0");
    std::fs::write(runs.join("run_20261219_110000_combined.jsonl"), format!("{measured}{AN_ERROR}").replace("10:00:00", "11:00:00")).unwrap();
    // No end: the PC crashed or restarted, or the program was ended from outside.
    std::fs::write(runs.join("run_20261219_120000_xbar.jsonl"), START.replace("10:00:00", "12:00:00").replace("\"test\":\"combined\"", "\"test\":\"xbar\"")).unwrap();
    let out = mogaki().args(["runs", "--runs"]).arg(&runs).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let text = printed(&out);
    let lines: Vec<&str> = text.lines().collect();
    // The printed columns are padded so that they line up. Here one space is left between them.
    let spaced: Vec<String> = lines.iter().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    assert_eq!(spaced, [
        "Started Test Tested Highest clock Result".to_string(),
        "2026-12-19 12:00:00 XBAR 1:00 Didn't finish".to_string(),
        "2026-12-19 11:00:00 Combined 1:00 SYS 2,790 MHz Error in SYS: wrong data".to_string(),
        "2026-12-19 10:00:00 Combined 1:00 No Errors Found".to_string(),
        format!("3 runs in {}", runs.display()),
    ], "{text}");
    let column = lines[0].find("Result").unwrap();
    for (line, result) in lines[1..4].iter().zip(["Didn't finish", "Error in SYS", "No Errors Found"]) {
        assert_eq!(line.find(result), Some(column), "{text}");
    }
}

#[test]
fn a_saved_run_is_shown_again_as_its_test_ended() {
    for (name, test, fake, length, code, result) in [
        ("no_errors", "xbar", "xbar=", "1", 0, "no_errors"),
        ("error", "sys", "sys=error@0.3", "600", 1, "error"),
        ("counted", "sys --keep-going", "sys=error@0.3,error@0.6", "1.5", 3, "errors_counted"),
        ("nothing", "xbar", "xbar=unavailable", "600", 2, "nothing_ran"),
    ] {
        let runs = folder(&format!("shown_{name}"));
        let test = mogaki().args(test.split_whitespace()).args(["--for", length, "--runs"]).arg(&runs).env("STRESS_FAKE", fake).output().unwrap();
        assert_eq!(test.status.code(), Some(code), "{name}: {}", printed(&test));
        let file = newest(&runs);

        // The same text that the test printed, and the same exit code.
        let shown = mogaki().arg("show").arg(&file).output().unwrap();
        assert_eq!(shown.status.code(), Some(code), "{name}: {}", printed(&shown));
        assert!(!printed(&shown).trim().is_empty() && printed(&test).contains(&format!("\n{}", printed(&shown))), "{name}: the test printed\n{}\nand show\n{}", printed(&test), printed(&shown));

        // For a program: the same object as in the list of runs.
        let shown = mogaki().args(["show", "--lines"]).arg(&file).output().unwrap();
        let run = json(printed(&shown).trim_end());
        assert_eq!(shown.status.code(), Some(code), "{name}: {run}");
        assert_eq!((run["state"].as_str(), run["result"].as_str(), run["exit_code"].as_i64()), (Some("ended"), Some(result), Some(code as i64)), "{name}: {run}");
        assert_eq!((run["path"].as_str(), run["test"].as_str()), (Some(file.display().to_string().as_str()), test_name(name)), "{name}: {run}");
        // A variable sets the pretend loads, and it is named under the run's result.
        assert_eq!(run["text"].as_str().map(|text| format!("{text}\nModified test: STRESS_FAKE\n")), Some(printed(&mogaki().arg("show").arg(&file).output().unwrap())), "{name}");
        assert_eq!(run["variables"], serde_json::json!({"STRESS_FAKE": fake}), "{name}: {run}");
        let listed = mogaki().args(["runs", "--lines", "--runs"]).arg(&runs).output().unwrap();
        assert_eq!(json(printed(&listed).trim_end()), run, "{name}");
    }
}

/// With --keep-going a test goes on after wrong data, and can still end by an error of another kind. What it had
/// counted until then is named under that error. A list of runs has the error alone.
#[test]
fn an_error_after_counted_wrong_data_says_what_was_counted() {
    // SYS reports twice and the test goes on. Then the driver reports an error in XBAR.
    let (error, counted) = ("Error in XBAR after 0:02: the driver reported an error.", "Errors in SYS: wrong data 2 times in 0:02.");
    let in_short = "Error in XBAR: driver error";
    for (name, lines) in [("text", false), ("lines", true)] {
        let runs = folder(&format!("counted_then_error_{name}"));
        let test = mogaki().args(["combined", "--keep-going", "--for", "60"]).args(lines.then_some("--lines")).arg("--runs").arg(&runs)
            .env("STRESS_FAKE", "sys=error@0.5,error@1;xbar=driver@2").output().unwrap();
        assert_eq!(test.status.code(), Some(1), "{}", printed(&test));
        if lines {
            // Read as the window reads it.
            let mut live = mogaki::run::Run::default();
            printed(&test).lines().for_each(|line| live.take_line(line));
            assert_eq!(live.outcome.expect("the run ended").text(), format!("{error}\n{counted}"));
            assert_eq!(printed(&test).lines().map(json).next_back().unwrap()["counted"], serde_json::json!({"sys": 2}));
        } else {
            assert!(printed(&test).contains(&format!("\n{error}\n{counted}\nModified test: STRESS_FAKE\n")), "{}", printed(&test));
        }

        let file = newest(&runs);
        let shown = mogaki().arg("show").arg(&file).output().unwrap();
        assert_eq!((printed(&shown), shown.status.code()), (format!("{error}\n{counted}\nModified test: STRESS_FAKE\n"), Some(1)));
        let list = mogaki().args(["runs", "--runs"]).arg(&runs).output().unwrap();
        assert!(printed(&list).contains(&format!("  {in_short}   Modified test: STRESS_FAKE\n")), "{}", printed(&list));

        let shown = json(printed(&mogaki().args(["show", "--lines"]).arg(&file).output().unwrap()).trim_end());
        assert_eq!((shown["result"].as_str(), shown["load"].as_str(), shown["kind"].as_str()), (Some("error"), Some("xbar"), Some("driver_error")), "{shown}");
        assert_eq!((&shown["counted"], shown["summary"].as_str()), (&serde_json::json!({"sys": 2}), Some(in_short)), "{shown}");
        assert_eq!(shown["text"].as_str(), Some(format!("{error}\n{counted}").as_str()), "{shown}");
        assert_eq!(json(printed(&mogaki().args(["runs", "--lines", "--runs"]).arg(&runs).output().unwrap()).trim_end()), shown);
    }

    // The load that had the error can have reported wrong data before it, and more than one load can have.
    let runs = folder("counted_then_error_more");
    let test = mogaki().args(["combined", "--keep-going", "--for", "60", "--runs"]).arg(&runs).env("STRESS_FAKE", "xbar=error@0.4,crash@2;video=error@0.6").output().unwrap();
    let all = "Error in XBAR after 0:02: it ended unexpectedly.\nErrors in XBAR: wrong data once in 0:02.\nErrors in Video: wrong data once in 0:02.\n";
    assert!(test.status.code() == Some(1) && printed(&test).contains(&format!("\n{all}")), "{}", printed(&test));
    assert!(printed(&mogaki().arg("show").arg(newest(&runs)).output().unwrap()).starts_with(all));
}

#[test]
fn the_time_tested_is_the_time_of_the_error() {
    // The error's time is rounded up, and what was counted at the reading before it would be rounded down.
    let runs = folder("time_of_the_error");
    let test = mogaki().args(["combined", "--keep-going", "--for", "60", "--runs"]).arg(&runs).env("STRESS_FAKE", "sys=error@1;xbar=driver@2.62").output().unwrap();
    let lines = "Error in XBAR after 0:03: the driver reported an error.\nErrors in SYS: wrong data once in 0:03.\n";
    assert!(printed(&test).contains(&format!("\n{lines}")), "{}", printed(&test));
    let file = newest(&runs);
    assert!(printed(&mogaki().arg("show").arg(&file).output().unwrap()).starts_with(lines));
    let list = printed(&mogaki().args(["runs", "--runs"]).arg(&runs).output().unwrap());
    assert!(list.contains("  Combined      0:03  "), "{list}");
}

/// The test of the run above that has this name.
fn test_name(run: &str) -> Option<&'static str> {
    Some(if matches!(run, "error" | "counted") { "sys" } else { "xbar" })
}

#[test]
fn a_run_without_a_result_says_why_it_has_none() {
    let runs = folder("no_result");
    let show = |file: &PathBuf, lines: bool| {
        let out = mogaki().arg("show").args(lines.then_some("--lines")).arg(file).output().unwrap();
        // That a file couldn't be read is reported where `runs` reports it for a folder.
        let unread = !lines && out.status.code() == Some(66);
        assert!(if unread { out.stdout.is_empty() } else { out.stderr.is_empty() }, "{out:?}");
        (String::from_utf8_lossy(if unread { &out.stderr } else { &out.stdout }).trim_end().to_string(), out.status.code())
    };

    // No end, and no program is writing it: the PC crashed or restarted, or the program was ended from outside.
    let unfinished = runs.join("run_20261219_120000_combined.jsonl");
    std::fs::write(&unfinished, START).unwrap();
    assert_eq!(show(&unfinished, false), ("This run didn't finish.".to_string(), Some(4)));
    let (line, code) = show(&unfinished, true);
    assert_eq!((json(&line)["result"].as_str(), json(&line)["exit_code"].as_i64(), code), (Some("unfinished"), Some(4), Some(4)), "{line}");
    assert_eq!(std::fs::read_to_string(&unfinished).unwrap(), START, "showing a run adds nothing to its file");

    // Still running: a test that another program has started and not stopped yet.
    let mut going = mogaki().args(["xbar", "--lines", "--runs"]).arg(&runs).env("STRESS_FAKE", "xbar=").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut lines = BufReader::new(going.stdout.take().unwrap()).lines().map_while(Result::ok);
    let first = json(&lines.next().expect("where the run file is"));
    let file = PathBuf::from(first["path"].as_str().expect("the run file's place"));
    // The first line is written to the file before it is printed.
    lines.next().expect("the run's first line");
    assert_eq!(show(&file, false), ("This run is going on.".to_string(), Some(5)));
    let (line, code) = show(&file, true);
    // Nothing is said of what wasn't read, such as the variables.
    assert_eq!((json(&line)["state"].as_str(), json(&line).get("result"), json(&line).get("variables"), code), (Some("running"), None, None, Some(5)), "{line}");
    drop(going.stdin.take());
    lines.for_each(drop);
    assert_eq!(going.wait().unwrap().code(), Some(2), "a test that was stopped before anything ran");
    assert_eq!(show(&file, false).1, Some(2));

    // A file that isn't a run file, and a file that doesn't exist.
    let not_text = runs.join("run_20261218_120000_xbar.jsonl");
    std::fs::write(&not_text, [0xff, 0xfe, 0x00, 0xff]).unwrap();
    assert_eq!(show(&not_text, false), (format!("{} couldn't be read: it isn't a run file.", not_text.display()), Some(66)));
    let (said, code) = show(&runs.join("none.jsonl"), false);
    assert!(said.starts_with(&format!("{} couldn't be read: ", runs.join("none.jsonl").display())) && code == Some(66), "{said}");
    let (line, code) = show(&runs.join("none.jsonl"), true);
    assert_eq!((json(&line)["state"].as_str(), json(&line).get("variables"), code), (Some("unreadable"), None, Some(66)), "{line}");
}

/// A run file can come from someone else, and can be made to keep the program busy. Each of these is read in a
/// moment, and in little more memory than the file is long.
#[test]
fn a_file_that_is_made_to_be_slow_or_large_is_read_in_a_moment() {
    let runs = folder("made_to_be_slow");
    let show = |name: &str, lines: &[String], more_mb: u64| {
        let file = runs.join(name);
        std::fs::write(&file, lines.concat()).unwrap();
        let mut show = mogaki();
        show.arg("show");
        if cfg!(target_os = "linux") {
            // How much memory the program may ask for: 120 MB, which is ample for a file of a few lines, plus
            // `more_mb`.
            show = std::process::Command::new("sh");
            show.args(["-c", &format!("ulimit -v {}; exec \"$0\" show \"$1\"", (120 + more_mb) * 1024), env!("CARGO_BIN_EXE_mogaki")]);
        }
        let started = Instant::now();
        let out = show.arg(&file).output().unwrap();
        assert!(printed(&out).starts_with("No Errors Found\n") && out.status.code() == Some(0), "{name}: {out:?}");
        assert!(started.elapsed() < Duration::from_secs(2), "{name}: {:?}", started.elapsed());
    };
    let (start, end) = (START.to_string(), NO_ERRORS.to_string());
    // A line with very many fields.
    let fields = (0..60_000).map(|n| format!("\"a{n}\":1")).collect::<Vec<_>>().join(",");
    show("a_sample.jsonl", &[start.clone(), format!("{{\"t\":2.0,\"type\":\"sample\",{fields}}}\n"), end.clone()], 40);
    show("no_sample.jsonl", &[start.clone(), format!("{{\"t\":2.0,{fields}}}\n"), end.clone()], 40);
    // Very many measurements of a clock at one time.
    let sample = "{\"t\":2.0,\"type\":\"sample\",\"xbar_mhz\":2700.0,\"sys_mhz\":2750.0}\n";
    show("one_time.jsonl", &[start.clone(), sample.repeat(30_000), end.clone()], 40);
    // A line that takes sixteen times its size in memory as JSON.
    show("a_list.jsonl", &[start.clone(), format!("{{\"t\":2.0,\"a\":[0{}]}}\n", ",0".repeat(10_000_000)), end.clone()], 60);
    // Very many errors, each of which is looked for among those before it.
    let counted = "{\"t\":60.0,\"type\":\"counted\",\"load\":\"xbar\"}\n".repeat(40_000);
    let errors = "{\"t\":60.0,\"type\":\"test_error\",\"load\":\"sys\",\"kind\":\"wrong_data\",\"during\":\"the test\"}\n";
    show("errors.jsonl", &[start.clone(), counted, errors.repeat(40_000), end.clone()], 40);
}

#[test]
fn a_file_above_a_gigabyte_is_not_read() {
    let runs = folder("too_large");
    let file = runs.join("run_20261219_100000_combined.jsonl");
    std::fs::write(&file, format!("{START}{NO_ERRORS}")).unwrap();
    // The rest of it takes no room on the disk.
    std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_len((1 << 30) + 1).unwrap();
    let started = Instant::now();
    let shown = mogaki().arg("show").arg(&file).output().unwrap();
    assert_eq!((String::from_utf8_lossy(&shown.stderr).into_owned(), shown.status.code()), (format!("{} couldn't be read: it is larger than 1 GB.\n", file.display()), Some(66)));
    let list = printed(&mogaki().args(["runs", "--runs"]).arg(&runs).output().unwrap());
    assert!(list.lines().nth(1).is_some_and(|run| run.starts_with("2026-12-19 10:00:00  Combined") && run.ends_with("  Couldn't be read")), "{list}");
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    std::fs::remove_file(&file).unwrap();
}

/// What `show` prints of a file with this text and its exit code, and the same run as JSON.
fn shown(runs: &std::path::Path, name: &str, text: &str) -> (String, Option<i32>, Value) {
    let file = runs.join(name);
    std::fs::write(&file, text).unwrap();
    let show = mogaki().arg("show").arg(&file).output().unwrap();
    (printed(&show), show.status.code(), json(printed(&mogaki().args(["show", "--lines"]).arg(&file).output().unwrap()).trim_end()))
}

/// Some editors put a mark before a text that they save in UTF-8, and so does Windows PowerShell. The first line has
/// the run's variables.
#[test]
fn a_run_file_that_was_saved_again_with_a_mark_before_it_has_its_first_line() {
    let runs = folder("byte_order_mark");
    let start = START.replace("\"v\":1", "\"v\":1,\"variables\":{\"STRESS_FAKE\":\"xbar=\"}");
    let (said, code, run) = shown(&runs, "run_20250101_000000_combined.jsonl", &format!("\u{feff}{start}{NO_ERRORS}"));
    assert_eq!((said.as_str(), code), ("No Errors Found\n  XBAR   1:00\n  SYS    1:00\nModified test: STRESS_FAKE\n", Some(0)));
    assert_eq!((run["started"].as_str(), &run["variables"]["STRESS_FAKE"]), (Some("2026-12-19 10:00:00"), &Value::from("xbar=")));
}

/// A later version can have a load that this one doesn't.
#[test]
fn a_run_of_a_load_that_is_not_known_here_has_a_result_that_is_not_known() {
    let runs = folder("unknown_load");
    let (start, end) = (START.replace("\"sys\"", "\"cache\""), NO_ERRORS.replace("\"sys\"", "\"cache\""));
    for (name, start, end) in [
        ("beside_one_that_is.jsonl", start.clone(), end.clone()),
        ("alone.jsonl", start.lines().filter(|line| !line.contains("ready\",\"load\":\"xbar")).collect::<Vec<_>>().join("\n").replace("\"xbar\",", "") + "\n", end.replace("\"xbar\":60.0,", "")),
        ("nothing_ran.jsonl", start.clone(), end.replace("no_errors", "nothing_ran")),
    ] {
        let (said, code, run) = shown(&runs, name, &format!("{start}{end}"));
        assert_eq!((said.as_str(), code), ("Unknown result\n", Some(4)), "{name}: {run}");
    }
}

/// A run file can come from someone else. What a terminal shows of it can't clear the screen or add a line.
#[test]
fn a_text_of_a_run_file_does_nothing_to_the_terminal() {
    let runs = folder("control_characters");
    let start = START.replace("\"combined\"", "\"a\\u001b[2K\\rtest\"").replace("2026-12-19 10:00:00", "2026-12-19\\nNo Errors Found").replace("\"v\":1", "\"v\":1,\"variables\":{\"STRESS\\u009b1mFAKE\\nNo Errors Found\":\"xbar=\"}");
    let (said, code, _) = shown(&runs, "run_20261219_100000_combined.jsonl", &format!("{start}{AN_ERROR}"));
    assert_eq!((said.as_str(), code), ("Error in SYS after 1:00: wrong data.\nModified test: STRESS 1mFAKE No Errors Found\n", Some(1)));
    let list = printed(&mogaki().args(["runs", "--runs"]).arg(&runs).output().unwrap());
    assert!(list.lines().count() == 3 && list.contains("\n2026-12-19 No Errors Found  a [2K test"), "{list:?}");
    // The next test names a run that has no end.
    std::fs::write(runs.join("run_20261219_100000_combined.jsonl"), &start).unwrap();
    let test = printed(&mogaki().args(["xbar", "--for", "0.5", "--runs"]).arg(&runs).env("STRESS_FAKE", "xbar=").output().unwrap());
    assert!(test.contains("\nThe last run (a [2K test) didn't finish: "), "{test:?}");
}

/// The list is a table whatever is in it: a test of a hundred hours, or one of a later version with a longer name.
#[test]
fn the_columns_of_the_list_have_room_for_what_is_in_them() {
    let runs = folder("columns");
    std::fs::write(runs.join("run_20261219_100000_combined.jsonl"), format!("{START}{NO_ERRORS}")).unwrap();
    std::fs::write(runs.join("run_20261219_110000_everything.jsonl"), format!("{}{}", START.replace("\"combined\"", "\"everything\""), NO_ERRORS.replace("60.0", "360000.0"))).unwrap();
    let list = printed(&mogaki().args(["runs", "--runs"]).arg(&runs).output().unwrap());
    let lines: Vec<&str> = list.lines().collect();
    assert_eq!(lines[..3], [
        "Started              Test           Tested  Highest clock    Result",
        "2026-12-19 10:00:00  everything  100:00:00                   No Errors Found",
        "2026-12-19 10:00:00  Combined         1:00                   No Errors Found",
    ], "{list}");
}

#[test]
fn words_that_are_not_understood_are_said_and_nothing_is_done() {
    let runs = folder("not_understood");
    for (words, problem) in [
        // Each of these would otherwise open the window, or start a test without an end.
        (&["--for", "60"][..], "--for needs a test."),
        (&["--lines"], "--lines needs a test."),
        (&["core", "--for", "soon"], "--for needs a number of seconds."),
        (&["core", "--for"], "--for needs a number of seconds."),
        (&["core", "--until", "noon"], "Unknown option --until."),
        (&["runs", "--keep-going"], "--keep-going can't be used with runs."),
        (&["show"], "show needs a run file."),
        (&["core", "xbar"], "Too many arguments: xbar."),
        (&["core", "--for", "5", "--for", "6"], "--for is given twice."),
    ] {
        let out = mogaki().args(words).args(["--runs"]).arg(&runs).env("STRESS_FAKE", "core=;xbar=").output().unwrap();
        // On stderr, so that a program reading the output doesn't take it for output.
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!((out.status.code(), printed(&out).as_str()), (Some(64), ""), "{words:?}: {said}");
        assert!(said.contains(&format!("\n{problem}\n")) && said.contains("mogaki combined"), "{words:?}: {said}");
    }
    assert!(std::fs::read_dir(&runs).unwrap().next().is_none(), "no test was started");
}

#[test]
fn help_names_every_command_option_and_exit_code() {
    for words in [&["help"][..], &["--help"], &["-h"], &["/?"], &["core", "--help"]] {
        let out = mogaki().args(words).output().unwrap();
        let said = printed(&out);
        assert_eq!(out.status.code(), Some(0), "{words:?}: {said}");
        for named in ["mogaki core", "mogaki combined", "mogaki xbar", "mogaki sys", "mogaki video", "mogaki runs", "mogaki show <run file>", "--for <seconds>", "--keep-going", "--runs <folder>", "--lines", "the GUI", "Ctrl+C"] {
            assert!(said.contains(named), "{words:?} should name {named}: {said}");
        }
        for code in ["0 no errors found", "1 error found", "2 nothing ran", "3 errors counted", "4 the run didn't finish", "5 the run is going on", "With show and runs: 66 the file or folder couldn't be read", "64 the command line"] {
            assert!(said.contains(code), "{words:?} should say {code}: {said}");
        }
        // How a test is stopped, and the form in which PowerShell waits for one. docs/command-line.md has the rest.
        let in_one_line = said.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(in_one_line.contains("Ctrl+C stops a test. In PowerShell, start one like this: .\\mogaki core | Out-Host "), "{words:?}: {said}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_window_that_cannot_open_says_why_in_a_file() {
    // Started by a double-click, the program has no terminal to print to.
    let runs = folder("no_window");
    let out = mogaki().arg("--runs").arg(&runs).env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY").env_remove("WAYLAND_SOCKET").output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let files: Vec<_> = std::fs::read_dir(&runs).unwrap().map(|entry| entry.unwrap().path()).collect();
    let [note] = &files[..] else { panic!("one file should say why: {files:?}") };
    let text = std::fs::read_to_string(note).unwrap();
    assert!(note.file_name().unwrap().to_string_lossy().starts_with("crash_") && text.contains("The window couldn't be opened: "), "{note:?}: {text}");
    // The note isn't listed as a run.
    let out = mogaki().args(["runs", "--runs"]).arg(&runs).output().unwrap();
    assert!(!printed(&out).contains("crash"), "{}", printed(&out));
}

#[test]
fn a_reader_that_goes_away_is_no_error() {
    // As with `mogaki runs | head -1`: the reader takes what it needs and closes the pipe.
    let runs = folder("reader_gone");
    std::fs::write(runs.join("run_20261219_100000_combined.jsonl"), format!("{START}{NO_ERRORS}")).unwrap();
    let mut list = mogaki().args(["runs", "--runs"]).arg(&runs).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    drop(list.stdout.take());
    let out = list.wait_with_output().unwrap();
    assert_eq!((out.status.code(), String::from_utf8_lossy(&out.stderr).as_ref()), (Some(0), ""));

    // A test still runs to its end, and its run file is complete.
    let mut test = mogaki().args(["xbar", "--for", "1", "--runs"]).arg(&runs).env("STRESS_FAKE", "xbar=").stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    drop(test.stdout.take());
    let out = test.wait_with_output().unwrap();
    assert_eq!((out.status.code(), String::from_utf8_lossy(&out.stderr).as_ref()), (Some(0), ""));
    let saved = std::fs::read_to_string(newest(&runs)).unwrap();
    assert!(saved.lines().last().is_some_and(|line| json(line)["result"] == "no_errors"), "{saved}");
}

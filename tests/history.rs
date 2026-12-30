//! The list of the runs folder: as `mogaki runs` prints it, and as the GUI updates it while it is on the screen. The
//! run files are written by the tests.

mod common;

use common::{mogaki, AN_ERROR, NO_ERRORS, START};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use mogaki::history::{Entry, Folder, State};
use mogaki::os;
use mogaki::test::Load;
use mogaki::text::Outcome;

fn folder(name: &str) -> PathBuf {
    common::new_folder(&format!("history_{name}"))
}

/// Waits until a file that the test has closed is no longer marked as being written. On Linux the mark is a lock on
/// the open file. A program that another test starts at that moment inherits the open file and keeps it for a few
/// milliseconds, until it has started.
fn let_go(path: &Path) {
    let closed = std::time::Instant::now();
    while os::being_written(path) {
        assert!(closed.elapsed().as_secs() < 5, "{} is still marked as being written", path.display());
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// What `mogaki runs --lines` prints of the folder: one JSON object for each run.
fn listed(folder: &PathBuf) -> Vec<Value> {
    let out = mogaki().args(["runs", "--lines", "--runs"]).arg(folder).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    String::from_utf8_lossy(&out.stdout).lines().map(|line| serde_json::from_str(line).expect("every line is JSON")).collect()
}

/// One line for each of those runs: start, test, time tested, result, highest core and video clock.
fn in_short(runs: &[Value]) -> Vec<String> {
    let result = |run: &Value| match run["state"].as_str() {
        Some("ended") => run["summary"].as_str().unwrap().to_string(),
        Some("unreadable") => format!("unreadable: {}", run["why"].as_str().unwrap()),
        state => state.unwrap_or("").to_string(),
    };
    runs.iter().map(|run| format!("{} | {} | {} | {} | {} | {}", run["started"].as_str().unwrap(), run["test"].as_str().unwrap(), run["tested_secs"], result(run), run["highest_core_mhz"], run["highest_video_mhz"])).collect()
}

/// One line for each run in a list from the library, in the same form.
fn lines(entries: &[Entry]) -> Vec<String> {
    let result = |state: &State| match state {
        State::Ended(outcome) => outcome.in_a_list(),
        State::Running => "running".to_string(),
        State::Unreadable(why) => format!("unreadable: {why}"),
    };
    entries.iter().map(|e| format!("{} | {} | {:?} | {} | {:?} | {:?}", e.started, e.test, e.tested_secs, result(&e.state), e.highest_mhz[Load::Core.index()], e.highest_mhz[Load::Video.index()])).collect()
}

#[test]
fn the_runs_of_a_folder_are_listed_newest_first() {
    let folder = folder("listed");
    std::fs::write(folder.join("run_20261219_100000_combined.jsonl"), format!("{START}{NO_ERRORS}")).unwrap();
    std::fs::write(folder.join("run_20261219_110000_combined.jsonl"), format!("{START}{AN_ERROR}").replace("10:00:00", "11:00:00")).unwrap();
    // No end: the PC crashed or restarted, or the program was ended from outside.
    std::fs::write(folder.join("run_20261219_120000_combined.jsonl"), START.replace("10:00:00", "12:00:00")).unwrap();
    // An empty file, which a PC crash can leave behind. The start and the test are taken from its name.
    std::fs::write(folder.join("run_20261219_130000_core.jsonl"), "").unwrap();
    // A test and a result that this version doesn't know, and no start time.
    std::fs::write(folder.join("run_20261218_130000_other.jsonl"), "{\"t\":0.0,\"type\":\"run_start\",\"test\":\"other\"}\n{\"t\":9.0,\"type\":\"run_end\",\"result\":\"another_result\"}\n").unwrap();
    // Not text, so it can't be read as a run.
    std::fs::write(folder.join("run_20261218_120000_xbar.jsonl"), [0xff, 0xfe, 0x00, 0xff]).unwrap();
    // Not run files.
    std::fs::write(folder.join("notes.txt"), "a note").unwrap();
    std::fs::write(folder.join("run_20261219_100000_combined.jsonl.bak"), START).unwrap();

    let runs = listed(&folder);
    assert_eq!(in_short(&runs), [
        "2026-12-19 13:00:00 | core | null | Didn't finish | null | null",
        "2026-12-19 12:00:00 | combined | 60.0 | Didn't finish | 2850.0 | 2700.0",
        "2026-12-19 11:00:00 | combined | 60.2 | Error in SYS: wrong data | 2850.0 | 2700.0",
        "2026-12-19 10:00:00 | combined | 60.0 | No Errors Found | 2850.0 | 2700.0",
        "2026-12-18 13:00:00 | other | null | Unknown result | null | null",
        "2026-12-18 12:00:00 | xbar | null | unreadable: it isn't a run file | null | null",
    ]);
    // Each has its file, the result as the run file's last line names it, and the exit code of its test.
    assert_eq!(runs[2]["path"], folder.join("run_20261219_110000_combined.jsonl").display().to_string());
    let ends: Vec<String> = runs.iter().map(|run| format!("{} {}", run["result"], run["exit_code"])).collect();
    assert_eq!(ends, ["\"unfinished\" 4", "\"unfinished\" 4", "\"error\" 1", "\"no_errors\" 0", "\"another_result\" 4", "null null"]);
    assert_eq!(runs[2]["text"], "Error in SYS after 1:00: wrong data.");
    // A folder that was named and doesn't exist is an error, not an empty list.
    let out = mogaki().args(["runs", "--lines", "--runs"]).arg(folder.join("none")).output().unwrap();
    assert_eq!((out.status.code(), out.stdout.len()), (Some(66), 0));
    assert!(String::from_utf8_lossy(&out.stderr).starts_with(&format!("{} couldn't be read: ", folder.join("none").display())), "{out:?}");
}

#[test]
fn a_line_inside_a_run_file_does_not_say_which_file_it_is() {
    let folder = folder("names_another");
    let elsewhere = folder.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    // Another run, with another result, a file that isn't a run's, and a file that isn't there.
    let (other, text, nothing) = (elsewhere.join("other.jsonl"), elsewhere.join("private.txt"), elsewhere.join("none.jsonl"));
    std::fs::write(&other, format!("{START}{AN_ERROR}")).unwrap();
    std::fs::write(&text, "not a run").unwrap();
    // The two lines that a running engine sends about its file, and never saves in it: where the file is, and that
    // the run couldn't be saved.
    let about = |named: &Path| {
        let named = named.display().to_string();
        format!("{}\n{}\n", serde_json::json!({"type": "run_file", "path": named}), serde_json::json!({"type": "not_saved", "folder": "elsewhere", "path": named, "why": "no room"}))
    };
    let files = [
        (folder.join("run_20261219_100000_combined.jsonl"), format!("{START}{NO_ERRORS}{}", about(&other))),
        (folder.join("run_20261219_090000_combined.jsonl"), format!("{}{START}{NO_ERRORS}", about(&other)).replace("10:00:00", "09:00:00")),
        (folder.join("run_20261219_080000_combined.jsonl"), format!("{START}{NO_ERRORS}{}", about(&text)).replace("10:00:00", "08:00:00")),
        (folder.join("run_20261219_070000_combined.jsonl"), format!("{START}{NO_ERRORS}{}", about(&nothing)).replace("10:00:00", "07:00:00")),
    ];
    for (path, lines) in &files {
        std::fs::write(path, lines).unwrap();
        // The run is the file that was read, and that file is a saved one.
        let run = mogaki::run::Run::from_file(path).unwrap();
        assert_eq!((run.path.as_deref(), run.not_saved.as_deref()), (Some(path.as_path()), None), "{}", path.display());
        // The command names the file it was given, with that file's result.
        let out = mogaki().args(["show", "--lines"]).arg(path).output().unwrap();
        let shown: Value = serde_json::from_slice(&out.stdout).expect("one JSON object");
        assert_eq!((shown["path"].as_str(), shown["result"].as_str(), out.status.code()), (Some(path.display().to_string().as_str()), Some("no_errors"), Some(0)));
    }
    // The list has each run under its own file, which is the file that a click in the window opens.
    let own: Vec<PathBuf> = files.iter().map(|(path, _)| path.clone()).collect();
    let entries = Folder::default().list(&folder, |_| {});
    assert_eq!(entries.iter().map(|entry| entry.path.clone()).collect::<Vec<_>>(), own);
    assert!(entries.iter().all(|entry| entry.state == Entry::of_file(&entry.path).state && matches!(entry.state, State::Ended(Outcome::NoErrors(_)))), "{entries:?}");
    let listed = listed(&folder);
    assert_eq!(listed.iter().map(|run| PathBuf::from(run["path"].as_str().unwrap())).collect::<Vec<_>>(), own);
}

#[test]
fn a_clock_that_read_nothing_is_listed_and_no_clock_without_sensors() {
    let folder = folder("clocks");
    // An idle card's video clock can read 0 MHz, which is a valid reading.
    std::fs::write(folder.join("run_20261219_100000_combined.jsonl"), format!("{START}{NO_ERRORS}").replace("\"video\":2700", "\"video\":0").replace("\"video\":2650", "\"video\":0")).unwrap();
    // Without sensors a reading has only the loads' speeds.
    let speeds_only = START.lines().map(|line| line.split_once("\"temp\"").map_or(line.to_string(), |(time, rest)| format!("{time}{}", &rest[rest.find("\"xbar_gbs\"").unwrap()..]))).collect::<Vec<_>>().join("\n");
    let no_sensors = format!("{speeds_only}\n{NO_ERRORS}").replace("{\"t\":0.0,\"type\":\"test_start\"", "{\"t\":0.0,\"type\":\"no_sensors\",\"why\":\"no library\"}\n{\"t\":0.0,\"type\":\"test_start\"");
    std::fs::write(folder.join("run_20261219_090000_combined.jsonl"), no_sensors.replace("10:00:00", "09:00:00")).unwrap();
    assert_eq!(in_short(&listed(&folder)), [
        "2026-12-19 10:00:00 | combined | 60.0 | No Errors Found | 2850.0 | 0.0",
        "2026-12-19 09:00:00 | combined | 60.0 | No Errors Found | null | null",
    ]);
}

#[test]
fn the_highest_clock_is_one_that_the_run_tested() {
    let folder = folder("highest_clock");
    let highest = |hour: u32, run: String| {
        let path = folder.join(format!("run_20261219_{hour}0000_combined.jsonl"));
        std::fs::write(&path, run).unwrap();
        Entry::of_file(&path).highest_clock()
    };
    // The core clock is above all of them, and no load of this test is for it.
    let start = START.replace("\"loads\":[\"xbar\",\"sys\"]", "\"loads\":[\"xbar\",\"sys\",\"video\"]").replace("\"limit\":0", "\"limit\":0,\"xbar_mhz\":2710.0,\"sys_mhz\":2790.0");
    let sys_ready = "{\"t\":1.0,\"type\":\"load_ready\",\"load\":\"sys\",\"info\":\"\"}\n";
    let start = start.replace(sys_ready, &format!("{sys_ready}{}", sys_ready.replace("sys", "video")));
    assert_eq!(highest(10, format!("{start}{NO_ERRORS}")), Some((Load::Sys, 2790.0)));
    assert_eq!(highest(11, start.clone()), Some((Load::Sys, 2790.0)));
    // With an error it is the clock of the load that had it, also when others were higher.
    let in_xbar = AN_ERROR.replace("\"load\":\"sys\"", "\"load\":\"xbar\"");
    assert_eq!(highest(12, format!("{start}{in_xbar}")), Some((Load::Xbar, 2710.0)));
    let counted = "{\"t\":61.5,\"type\":\"run_end\",\"result\":\"errors_counted\",\"counted\":{\"xbar\":2},\"tested_secs\":{\"xbar\":60.0,\"sys\":60.0},\"left_out\":[]}\n";
    assert_eq!(highest(13, format!("{start}{counted}")), Some((Load::Xbar, 2710.0)));
    // A load that was left out before it ran doesn't count.
    let left_out = "{\"t\":0.5,\"type\":\"load_left_out\",\"load\":\"sys\",\"reason\":\"could_not_start\"}\n";
    let without_sys = start.replace(sys_ready, left_out);
    assert_eq!(highest(14, without_sys), Some((Load::Xbar, 2710.0)));
    // Where the XBAR and SYS clocks aren't measured, the clock of another load doesn't stand in for that of an error.
    assert_eq!(highest(15, format!("{START}{NO_ERRORS}")), None);
    assert_eq!(highest(16, format!("{START}{AN_ERROR}")), None);
}

#[test]
fn a_run_that_is_being_written_is_not_one_that_did_not_finish() {
    let folder = folder("being_written");
    let path = folder.join("run_20261219_100000_combined.jsonl");
    let (mut file, writing) = os::create_run_file(&path).unwrap();
    assert!(writing.is_some(), "the file is marked as being written");
    file.write_all(START.as_bytes()).unwrap();
    let mut listing = Folder::default();
    // Still running: listed by its name, without reading the file.
    assert!(os::being_written(&path));
    assert_eq!(lines(&listing.list(&folder, |_| {})), ["2026-12-19 10:00:00 | Combined | None | running | None | None"]);
    assert_eq!(listing.files_read, 0);

    // Its program is gone and the file has no end, so the run didn't finish.
    drop((file, writing));
    let_go(&path);
    let entries = listing.list(&folder, |_| {});
    assert_eq!(lines(&entries), ["2026-12-19 10:00:00 | Combined | Some(60.0) | Didn't finish | Some(2850.0) | Some(2700.0)"]);
    assert_eq!(entries[0].state, State::Ended(Outcome::Unfinished { test_secs: Some(61.0) }));

    // A file without an end is checked again each time: its run may be going on now, or may have been going on
    // without the mark.
    std::fs::remove_file(&path).unwrap();
    let (mut file, writing) = os::create_run_file(&path).unwrap();
    file.write_all(START.as_bytes()).unwrap();
    assert_eq!(lines(&listing.list(&folder, |_| {})), ["2026-12-19 10:00:00 | Combined | None | running | None | None"]);
    file.write_all(NO_ERRORS.as_bytes()).unwrap();
    drop((file, writing));
    let_go(&path);
    assert_eq!(lines(&listing.list(&folder, |_| {})), ["2026-12-19 10:00:00 | Combined | Some(60.0) | No Errors Found | Some(2850.0) | Some(2700.0)"]);
}

/// Another program can lock a file for a moment, or the file's permissions can be corrected. Neither changes the
/// file.
#[cfg(unix)]
#[test]
fn a_file_that_could_not_be_read_is_tried_again() {
    use std::os::unix::fs::PermissionsExt;
    let folder = folder("tried_again");
    let (run, no_run) = (folder.join("run_20261219_110000_combined.jsonl"), folder.join("run_20261219_100000_combined.jsonl"));
    std::fs::write(&run, format!("{START}{NO_ERRORS}")).unwrap();
    std::fs::write(&no_run, "a note").unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&run).is_ok() {
        return; // an administrator may read every file
    }
    let mut listing = Folder::default();
    let entries = lines(&listing.list(&folder, |_| {}));
    assert!(entries[0].contains(" | unreadable: Permission denied") && entries[1].contains(" | unreadable: it isn't a run file"), "{entries:?}");
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o644)).unwrap();
    let entries = lines(&listing.list(&folder, |_| {}));
    assert!(entries[0].contains(" | No Errors Found") && entries[1].contains(" | unreadable: it isn't a run file"), "{entries:?}");
    // A file that isn't a run file can't become one without a change.
    assert_eq!(listing.files_read, 3);
}

#[test]
fn a_file_is_read_again_only_when_it_has_changed() {
    let folder = folder("read_once");
    let (first, second) = (folder.join("run_20261219_100000_combined.jsonl"), folder.join("run_20261219_110000_combined.jsonl"));
    std::fs::write(&first, format!("{START}{NO_ERRORS}")).unwrap();
    std::fs::write(&second, START).unwrap();
    let mut listing = Folder::default();
    let mut grew = Vec::new();
    let entries = listing.list(&folder, |so_far| grew.push(so_far.len()));
    // The list is passed on as it grows, newest first.
    assert_eq!((listing.files_read, grew, entries.len()), (2, vec![1, 2], 2));
    assert_eq!(listing.list(&folder, |_| panic!("nothing had to be read")), entries);
    assert_eq!(listing.files_read, 2);

    // The run without an end gets one, as if it had been going on without the mark.
    std::fs::OpenOptions::new().append(true).open(&second).unwrap().write_all(AN_ERROR.as_bytes()).unwrap();
    let entries = listing.list(&folder, |_| {});
    assert_eq!(listing.files_read, 3);
    assert_eq!(lines(&entries)[0], "2026-12-19 10:00:00 | Combined | Some(60.2) | Error in SYS: wrong data | Some(2850.0) | Some(2700.0)");

    // A file that is gone is no longer listed, and one that comes back is read again.
    std::fs::remove_file(&first).unwrap();
    assert_eq!(listing.list(&folder, |_| {}).len(), 1);
    std::fs::write(&first, format!("{START}{NO_ERRORS}")).unwrap();
    assert_eq!((listing.list(&folder, |_| {}).len(), listing.files_read), (2, 4));
}

#[test]
fn a_test_from_a_terminal_leaves_a_run_alone_that_is_being_written() {
    let folder = folder("left_alone");
    // A run that is going on in another window: its file has no end yet.
    let path = folder.join("run_20000101_000000_combined.jsonl");
    let (mut file, writing) = os::create_run_file(&path).unwrap();
    file.write_all(START.as_bytes()).unwrap();
    let go = || {
        let out = mogaki().args(["xbar", "--for", "1", "--runs"]).arg(&folder).env("STRESS_FAKE", "xbar=").output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let said = go();
    assert!(!said.contains("didn't finish"), "{said}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), START, "nothing was added to the file");

    // Once no program is writing it, it is a run that didn't finish. That is reported once.
    drop((file, writing));
    let_go(&path);
    std::fs::remove_dir_all(&folder).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(&path, START).unwrap();
    let said = go();
    assert!(said.contains("The last run (combined) didn't finish: "), "{said}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), START, "nothing was added to the file");
    assert!(!go().contains("didn't finish"), "it is reported once");
}

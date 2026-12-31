//! Runs and errors that could get lost: two starts in the same second, a full disk, a run that is cut off after it
//! found an error, sensors that fail or don't answer, files that aren't what their names say, and folders that a
//! killed engine leaves behind. The loads are the pretend ones. Where a test needs the sensors to fail, they are a
//! stand-in.
#![cfg(unix)]

mod common;

use common::{mogaki, new_folder, START};
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
use mogaki::history::run_files;
use mogaki::run::Run;

fn printed(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn lines(file: &Path) -> Vec<Value> {
    std::fs::read_to_string(file).unwrap().lines().map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"))).collect()
}

/// `mogaki <words> --runs <folder>` with pretend loads that follow this script.
fn test(words: &str, runs: &Path, fake: &str) -> Command {
    let mut command = mogaki();
    command.args(words.split_whitespace()).arg("--runs").arg(runs).env("STRESS_FAKE", fake).env("STRESS_CLOCKS", "off").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    command
}

fn shown(file: &Path) -> (String, Option<i32>, Value) {
    let show = |lines: bool| mogaki().arg("show").args(lines.then_some("--lines")).arg(file).output().unwrap();
    let text = show(false);
    // That a file couldn't be read goes to the error output.
    let said = String::from_utf8_lossy(if text.stdout.is_empty() { &text.stderr } else { &text.stdout }).into_owned();
    (said, text.status.code(), serde_json::from_str(printed(&show(true)).trim_end()).unwrap())
}

#[test]
fn two_starts_in_the_same_second_have_a_file_each() {
    let runs = new_folder("lost_same_second");
    // Several, so that at least two start in the same second.
    let fakes = ["xbar=", "xbar=error@0.3", "xbar=", "xbar=error@0.3"];
    let started: Vec<_> = fakes.iter().map(|fake| test("xbar --for 1", &runs, fake).spawn().unwrap()).collect();
    let ended: Vec<Output> = started.into_iter().map(|child| child.wait_with_output().unwrap()).collect();
    assert_eq!(run_files(&runs).len(), 4, "{:?}", run_files(&runs));
    for out in &ended {
        let said = printed(out);
        let file = PathBuf::from(said.lines().find_map(|line| line.strip_prefix("Saved to ")).expect("where it was saved"));
        assert_eq!(Run::from_file(&file).unwrap().outcome.map(|outcome| outcome.exit_code()), out.status.code(), "{said}");
    }
    // The later files have a number at the end, and the list still shows the right test for each.
    assert!(run_files(&runs).iter().any(|file| file.to_string_lossy().ends_with("_xbar_2.jsonl")), "{:?}", run_files(&runs));
}

/// Limits every file that this command writes to this many bytes, as if the disk were full. A run without sensor
/// readings writes little: it reaches 1,000 bytes within a second.
fn on_a_full_disk(command: &mut Command, bytes: u64) -> &mut Command {
    unsafe {
        command.pre_exec(move || {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            let limit = libc::rlimit { rlim_cur: bytes, rlim_max: bytes };
            libc::setrlimit(libc::RLIMIT_FSIZE, &limit);
            Ok(())
        })
    }
}

#[test]
fn a_run_that_the_disk_has_no_room_for_is_not_called_saved() {
    let runs = new_folder("lost_full_disk");
    let out = on_a_full_disk(&mut test("xbar --for 5", &runs, "xbar=error@2"), 1000).output().unwrap();
    let said = printed(&out);
    assert!(said.contains("wrong data.") && said.contains(&format!("Couldn't save the run in {}.", runs.display())) && !said.contains("Saved to"), "{said}");
    assert_eq!(out.status.code(), Some(1));
    // A program that reads the lines is told as soon as it happens.
    let runs = new_folder("lost_full_disk_lines");
    let out = on_a_full_disk(&mut test("xbar --lines --for 3", &runs, "xbar="), 1000).output().unwrap();
    let mut live = Run::default();
    printed(&out).lines().for_each(|line| live.take_line(line));
    assert_eq!(live.not_saved.as_deref(), runs.to_str(), "{}", printed(&out));
    assert_eq!(printed(&out).matches("\"not_saved\"").count(), 1);
}

#[test]
fn a_run_that_is_cut_off_after_its_errors_says_so() {
    // Killed in the middle of the test, as a PC crash would, after wrong data was counted twice.
    let runs = new_folder("lost_counted");
    let mut child = test("combined --lines --keep-going --for 60", &runs, "sys=error@1,error@1.2;video=unavailable").spawn().unwrap();
    let mut counted = 0;
    for line in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
        counted += line.contains("\"type\":\"counted\"") as i32;
        if counted == 2 {
            break;
        }
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let file = &run_files(&runs)[0];
    let (said, code, run) = shown(file);
    assert_eq!((said.as_str(), code), ("Errors in SYS: wrong data 2 times in 0:01.\nVideo  didn't run: it couldn't start\nThis run didn't finish.\nModified test: STRESS_FAKE, STRESS_CLOCKS\n", Some(3)));
    assert_eq!((&run["result"], &run["finished"], &run["counted"]["sys"]), (&"errors_counted".into(), &false.into(), &2.into()), "{run}");
    // The next start reports it once, and the file shows the same result after that.
    let next = printed(&test("xbar --for 0.3", &runs, "xbar=").output().unwrap());
    assert!(next.contains("The last run (combined) didn't finish: ") && next.contains("Errors in SYS: wrong data 2 times (Video didn't run, didn't finish)"), "{next}");
    assert_eq!(shown(file).0, said);

    // Cut off while the Windows log was being read: the error is in the file and is the run's result.
    let file = runs.join("run_20261219_100000_combined.jsonl");
    std::fs::write(&file, format!("{START}{}", r#"{"t":61.2,"type":"load_fatal","load":"sys","kind":"driver_error","msg":"it was lost"}
{"t":61.2,"type":"test_error","load":"sys","kind":"driver_error","during":"the test","after_secs":60.2,"detail":"it was lost"}
{"t":61.3,"type":"waiting_for_log","secs":25.0}
"#)).unwrap();
    let (said, code, run) = shown(&file);
    assert_eq!((said.as_str(), code), ("Error in SYS after 1:00: the driver reported an error.\n", Some(1)));
    assert_eq!((&run["load"], &run["kind"], &run["finished"]), (&"sys".into(), &"driver_error".into(), &false.into()), "{run}");
}

#[test]
fn a_program_finds_what_failed_in_fields_of_its_own() {
    let runs = new_folder("lost_fields");
    test("combined --for 600", &runs, "xbar=unavailable;sys=error@1.2").output().unwrap();
    let run = shown(&run_files(&runs)[0]).2;
    assert_eq!((&run["result"], &run["load"], &run["kind"], &run["during"], &run["finished"]), (&"error".into(), &"sys".into(), &"wrong_data".into(), &"the test".into(), &true.into()), "{run}");
    assert!((1.0..2.0).contains(&run["after_secs"].as_f64().unwrap()), "{run}");
    assert_eq!((&run["tested"]["sys"], &run["left_out"]["xbar"], run["left_out"].as_object().unwrap().len()), (&1.0.into(), &"could_not_start".into(), 1), "{run}");
}

#[test]
fn a_file_that_is_no_run_file_is_not_taken_for_a_run_that_did_not_finish() {
    let runs = new_folder("lost_foreign");
    for (name, text) in [("run_20261219_100000_a.jsonl", "milk\nbread\n"), ("run_20261219_100001_b.jsonl", "{\"mine\":1}\n"), ("run_20261219_100002_c.jsonl", "No Errors Found\n  XBAR   0:39\n")] {
        std::fs::write(runs.join(name), text).unwrap();
        let (said, code, run) = shown(&runs.join(name));
        assert!(code == Some(66) && said.ends_with("couldn't be read: it isn't a run file.\n") && run["state"] == "unreadable", "{said}{run}");
    }
    // One byte in one reading isn't text. The rest of the run is still read.
    let file = runs.join("run_20261219_110000_combined.jsonl");
    let mut bytes = format!("{START}{}", common::AN_ERROR).into_bytes();
    let at = START.find("\"temp\":60").unwrap() + 3;
    bytes[at] = 0xff;
    std::fs::write(&file, bytes).unwrap();
    assert_eq!((shown(&file).0.as_str(), shown(&file).1), ("Error in SYS after 1:00: wrong data.\n", Some(1)));
}

#[test]
fn only_a_file_named_as_a_run_counts_as_the_last_run() {
    let runs = new_folder("lost_last");
    std::fs::write(runs.join("run_20261219_100000_combined.jsonl"), START).unwrap();
    let mine = runs.join("run_list.jsonl");
    std::fs::write(&mine, "{\"mine\":1}\n").unwrap();
    let said = printed(&test("xbar --for 0.3", &runs, "xbar=").output().unwrap());
    assert!(said.contains("The last run (combined) didn't finish: "), "{said}");
    assert_eq!(std::fs::read_to_string(&mine).unwrap(), "{\"mine\":1}\n");
}

#[test]
fn an_ended_engine_leaves_its_video_references_only_until_the_next_start() {
    let (runs, temp) = (new_folder("lost_references"), new_folder("lost_references_temp"));
    // The folder of a process that is gone, that of a running one (this test), and one with only a similar name.
    let mut gone = Command::new("true").spawn().unwrap();
    gone.wait().unwrap();
    let folders = [gone.id().to_string(), std::process::id().to_string(), "mine".to_string()].map(|of| temp.join(format!("mogaki_references_{of}")));
    for folder in &folders {
        std::fs::create_dir(folder).unwrap();
        std::fs::write(folder.join("hevc.bin"), "frames").unwrap();
    }
    test("xbar --for 0.3", &runs, "xbar=").env("TMPDIR", &temp).output().unwrap();
    assert_eq!(folders.map(|folder| folder.exists()), [false, true, true]);
}

#[cfg(target_os = "linux")]
fn with_sensors(command: &mut Command, standin: &str) -> Output {
    command.env("LD_LIBRARY_PATH", common::standin()).env("STANDIN", standin).output().unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn a_reading_that_fails_is_left_out() {
    let runs = new_folder("lost_reading");
    let out = with_sensors(&mut test("xbar --for 2", &runs, "xbar="), "sensors-fail@1");
    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let file = &run_files(&runs)[0];
    let samples: Vec<Value> = lines(file).into_iter().filter(|line| line["type"] == "sample").collect();
    assert_eq!((&samples[0]["temp"], &samples[0]["core"], &samples[0]["watts"]), (&60.into(), &2800.into(), &250.0.into()));
    let last = samples.last().unwrap();
    for reading in ["temp", "watts", "core", "mem", "video", "limit", "pstate"] {
        assert!(last.get(reading).is_none(), "{reading}: {last}");
    }
    assert!(last["xbar_gbs"].is_number(), "{last}");
    // Missing readings aren't shown as 0, and the highest is the highest of those that were read.
    let run = Run::from_file(file).unwrap();
    assert_eq!((run.reading.unwrap().temp_c, run.highest.temp_c, run.highest.core_mhz), (None, Some(60.0), Some(2800.0)));
}

#[cfg(target_os = "linux")]
#[test]
fn a_sensor_that_does_not_answer_stops_nothing() {
    let runs = new_folder("lost_sensor");
    let started = Instant::now();
    let out = with_sensors(&mut test("xbar --for 60", &runs, "xbar=error@2"), "sensors-hang@0.7");
    assert!(out.status.code() == Some(1) && started.elapsed() < Duration::from_secs(8), "{:?}\n{}", started.elapsed(), printed(&out));
    assert!(printed(&out).contains("Error in XBAR after 0:02: wrong data."), "{}", printed(&out));
    // The loads' speeds are still written.
    let samples: Vec<Value> = lines(&run_files(&runs)[0]).into_iter().filter(|line| line["type"] == "sample").collect();
    assert!(samples.last().is_some_and(|last| last.get("temp").is_none() && last["xbar_gbs"].is_number()), "{samples:?}");
}

/// A library that is loaded before the system's own and makes every write to a file slow, as on a slow disk. Writes
/// to the output (1) and the error output (2) keep their speed.
const SLOW_FILES: &str = r#"
use std::ffi::{c_int, c_long, c_void};
extern "C" { fn syscall(number: c_long, ...) -> c_long; }
#[no_mangle]
pub unsafe extern "C" fn write(to: c_int, what: *const c_void, bytes: usize) -> isize {
    if to > 2 { std::thread::sleep(std::time::Duration::from_millis(40)); }
    syscall(NUMBER, to, what, bytes) as isize
}
"#;

/// Builds such a library beside this folder of runs, and returns where it is, for `LD_PRELOAD`.
fn preloaded(runs: &Path, library: &str) -> PathBuf {
    let (source, built) = (runs.with_extension("rs"), runs.with_extension("so"));
    std::fs::write(&source, library.replace("NUMBER", &libc::SYS_write.to_string())).unwrap();
    let made = Command::new("rustc").args(["--edition", "2021", "--crate-type", "cdylib", "-o"]).args([&built, &source]).output().unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    built
}

#[test]
fn what_a_program_was_told_is_in_the_file_already() {
    let runs = new_folder("lost_told_first");
    let mut child = test("xbar --lines --keep-going --for 2", &runs, "xbar=error@0.5,error@1").env("LD_PRELOAD", preloaded(&runs, SLOW_FILES)).spawn().unwrap();
    // Each line has to be in the file by the time it is printed, while the engine goes on.
    let (mut file, mut errors) = (None, 0);
    for line in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
        let of: Value = serde_json::from_str(&line).unwrap();
        if of["type"] == "run_file" {
            file = Some(PathBuf::from(of["path"].as_str().unwrap()));
            continue;
        }
        let saved = std::fs::read_to_string(file.as_ref().expect("where the file is comes first")).unwrap();
        assert!(saved.lines().any(|saved| saved == line), "not in the file yet: {line}");
        errors += (of["type"] == "counted") as i32;
    }
    child.wait().unwrap();
    assert_eq!(errors, 2);
}

#[cfg(target_os = "linux")]
#[test]
fn an_error_is_not_reported_late_where_the_sensors_are_slow() {
    // Each reading of the sensors takes longer than the quarter second between two, and the three loads send fifteen
    // messages a second. XBAR reports wrong data two seconds after its start.
    let runs = new_folder("lost_slow_sensors");
    let out = with_sensors(&mut test("combined --for 60", &runs, "xbar=error@2"), "sensors-slow=300");
    assert!(out.status.code() == Some(1) && printed(&out).contains("Error in XBAR after 0:0"), "{}", printed(&out));
    let file = lines(&run_files(&runs)[0]);
    let at = |kind: &str| file.iter().find(|line| line["type"] == kind && line["load"] == "xbar").unwrap_or_else(|| panic!("no {kind} of XBAR"))["t"].as_f64().unwrap();
    // It is there two seconds after the start, or a little later. A busy PC is given two more.
    assert!(at("error") - at("load_start") < 4.0, "XBAR was started at {} s, and its error is in the run file at {} s", at("load_start"), at("error"));
    // The readings came, at their speed.
    assert!(file.iter().any(|line| line["type"] == "sample" && line["temp"] == 60), "{file:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn sensors_that_do_not_answer_at_the_start_do_not_keep_the_test_from_running() {
    // The driver doesn't come back from the first reading, which is asked for before the test starts.
    let runs = new_folder("lost_sensors_at_start");
    let mut child = test("xbar --for 1", &runs, "xbar=").env("LD_LIBRARY_PATH", common::standin()).env("STANDIN", "sensors-hang@0").spawn().unwrap();
    let waiting = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if waiting.elapsed() > Duration::from_secs(25) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("the program was still waiting for the sensors after 25 seconds, and its run file has {} lines", common::lines_so_far(&runs).len());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.code() == Some(0) && printed(&out).contains("No sensor readings.\n") && printed(&out).contains("No Errors Found\n  XBAR   0:01\n"), "{}", printed(&out));
    let file = lines(&run_files(&runs)[0]);
    assert_eq!(file.iter().find(|line| line["type"] == "no_sensors").expect("why there are no readings")["why"], "the driver didn't answer for 10 seconds");
    assert!(file.iter().filter(|line| line["type"] == "sample").all(|sample| sample.get("temp").is_none() && sample["xbar_gbs"].is_number()), "{file:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn readings_that_take_longer_than_they_are_waited_for_are_still_used() {
    // Every reading takes longer than the half second that the engine waits for one.
    let runs = new_folder("lost_late_readings");
    let out = with_sensors(&mut test("xbar --for 3", &runs, "xbar="), "sensors-slow=600");
    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let samples: Vec<Value> = lines(&run_files(&runs)[0]).into_iter().filter(|line| line["type"] == "sample").collect();
    let read = samples.iter().filter(|sample| sample["temp"] == 60 && sample["core"] == 2800).count();
    assert!(read >= 2 && read < samples.len(), "{read} of {} readings have the sensors: {samples:?}", samples.len());
}

#[test]
fn a_run_whose_file_is_gone_at_the_end_is_not_called_saved() {
    // The folder of the runs is removed while the test runs. Nothing that is written to the file fails then.
    let runs = new_folder("lost_removed");
    let child = test("xbar", &runs, "xbar=").spawn().unwrap();
    // A load that is stopped in its first half second counts as one that didn't run, and the engine's count of that
    // time is behind the file's readings by as long as one reading takes. A second of the test is past both.
    common::wait_until_tested(&runs, 1.0);
    std::fs::remove_dir_all(&runs).unwrap();
    unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    let out = child.wait_with_output().unwrap();
    let said = printed(&out);
    assert!(said.contains("No Errors Found") && said.contains(&format!("Couldn't save the run in {}.", runs.display())) && !said.contains("Saved to"), "{said}");
}

#[test]
fn the_folder_of_the_video_references_is_the_programs_own_and_is_gone_after_the_run() {
    use std::os::unix::fs::PermissionsExt;
    let (runs, temp) = (new_folder("lost_own_folder"), new_folder("lost_own_folder_temp"));
    // A test of a second. The engine counts the time tested from reading to reading, so on a busy PC a shorter one
    // can end as one in which nothing ran.
    let mut child = test("combined --for 1", &runs, "xbar=").env("TMPDIR", &temp).spawn().unwrap();
    common::wait_for(&runs, "the test's start", |lines| lines.iter().any(|line| line["type"] == "test_start"));
    let made: Vec<PathBuf> = std::fs::read_dir(&temp).unwrap().map(|entry| entry.unwrap().path()).collect();
    let [folder] = &made[..] else { panic!("one folder for the references: {made:?}") };
    // Only this user may look into it or write to it.
    assert_eq!(folder.metadata().unwrap().permissions().mode() & 0o777, 0o700, "{folder:?}");
    assert!(child.wait().unwrap().success());
    assert_eq!(std::fs::read_dir(&temp).unwrap().count(), 0, "the run left something in the folder for temporary files");
}

#[test]
fn a_folder_that_is_already_there_is_not_taken_for_the_video_references() {
    // Another user of the PC can make a folder with the name that the next engine will use, and put links into it.
    // Here the shell makes the folder under its own process number, and then becomes the program.
    let (runs, temp) = (new_folder("lost_folder_taken"), new_folder("lost_folder_taken_temp"));
    let mut shell = Command::new("sh");
    std::env::vars_os().map(|(name, _)| name).filter(|name| name.to_string_lossy().starts_with("STRESS_")).for_each(|name| {
        shell.env_remove(name);
    });
    shell.args(["-c", r#"mkdir "$TMPDIR/mogaki_references_$$" && echo theirs > "$TMPDIR/mogaki_references_$$/hevc.bin" && exec "$0" "$@""#, env!("CARGO_BIN_EXE_mogaki"), "combined", "--for", "1", "--runs"]).arg(&runs)
        .env("STRESS_FAKE", "xbar=").env("STRESS_CLOCKS", "off").env("TMPDIR", &temp).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let engine = shell.spawn().unwrap();
    let theirs = temp.join(format!("mogaki_references_{}", engine.id()));
    let out = engine.wait_with_output().unwrap();
    assert!(out.status.success() && printed(&out).contains("No Errors Found\n  XBAR   0:01\n  SYS    0:01\n  Video  0:01\n"), "{}", printed(&out));
    // The folder is as it was, and the engine's own is gone.
    assert_eq!(std::fs::read_to_string(theirs.join("hevc.bin")).ok().as_deref(), Some("theirs\n"));
    assert_eq!(std::fs::read_dir(&temp).unwrap().count(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn a_card_whose_name_the_driver_does_not_give_is_called_unknown() {
    let runs = new_folder("lost_no_name");
    let out = with_sensors(&mut test("xbar --for 0.3", &runs, "xbar="), "name-answers=1");
    assert!(printed(&out).contains("\nunknown card, driver 1.0\n"), "{}", printed(&out));
    // The run file has the word that every reader of it looks for.
    assert_eq!(lines(&run_files(&runs)[0])[0]["gpu"], "unknown");
}

#[cfg(target_os = "linux")]
#[test]
fn a_test_that_is_stopped_before_the_sensors_are_open_still_says_which_card_it_was() {
    // The window stops a test by closing its input, and here the input is closed from the start. Opening the sensors
    // takes longer than that, as it does on a PC that is busy.
    let runs = new_folder("lost_stopped_at_the_start");
    let out = with_sensors(&mut test("xbar --lines", &runs, "xbar="), "sensors-open=700");
    assert_eq!(out.status.code(), Some(2), "{}", printed(&out));
    let file = lines(&run_files(&runs)[0]);
    assert_eq!(serde_json::json!([file[0]["gpu"], file[0]["driver"], file[0]["card_memory_mib"]]), serde_json::json!(["Stand-in card", "1.0", 16384]), "{}", file[0]);
    assert!(file.iter().all(|line| line["type"] != "no_sensors"), "{file:?}");
    // The two clocks are switched off in these tests, and that is why they aren't read.
    let of_the_clocks: Vec<&str> = file.iter().filter(|line| line["type"] == "clock_not_read").filter_map(|line| line["why"].as_str()).collect();
    assert_eq!(of_the_clocks, ["STRESS_CLOCKS=off"; 2]);
}

#[cfg(target_os = "linux")]
#[test]
fn a_test_that_is_stopped_while_the_driver_does_not_answer_ends_soon_and_does_not_blame_the_driver() {
    let runs = new_folder("lost_stopped_without_an_answer");
    let started = Instant::now();
    let out = with_sensors(&mut test("xbar --lines", &runs, "xbar="), "sensors-hang@0");
    // The driver is given a moment more than a stop, and not the ten seconds of a test that goes on.
    assert!(out.status.code() == Some(2) && started.elapsed() < Duration::from_secs(8), "{:?}\n{}", started.elapsed(), printed(&out));
    let file = lines(&run_files(&runs)[0]);
    let why = |kind: &str| -> Vec<String> { file.iter().filter(|line| line["type"] == kind).filter_map(|line| Some(line["why"].as_str()?.to_string())).collect() };
    assert_eq!(why("no_sensors"), ["the test was stopped before the driver answered"]);
    assert_eq!(why("clock_not_read"), ["STRESS_CLOCKS=off"; 2]);
}

/// A script for a pretend XBAR that reports wrong data this many times, fifty times a second, from 0.3 seconds on.
/// With `SLOW_FILES`, saving a report takes longer than the time to the next one, so the engine falls behind.
fn a_flood_of(reports: usize) -> String {
    format!("xbar={}", vec!["counted@0.3"; reports].join(","))
}

#[test]
fn a_load_that_reports_without_a_pause_does_not_keep_the_engine_from_its_other_work() {
    // For three seconds there is always a report waiting. The test of two seconds ends on time all the same, and the
    // readings go on meanwhile.
    let runs = new_folder("lost_flood");
    let out = test("xbar --keep-going --for 2", &runs, &a_flood_of(150)).env("LD_PRELOAD", preloaded(&runs, SLOW_FILES)).output().unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", printed(&out));
    let file = lines(&run_files(&runs)[0]);
    let at = |kind: &str| file.iter().find(|line| line["type"] == kind).unwrap_or_else(|| panic!("no {kind}"))["t"].as_f64().unwrap();
    assert!(at("test_end") - at("test_start") < 3.5, "the test of two seconds took {:.1} s", at("test_end") - at("test_start"));
    let meanwhile = file.iter().filter(|line| line["type"] == "sample" && (at("test_start") + 0.8..at("test_start") + 1.8).contains(&line["t"].as_f64().unwrap())).count();
    assert!(meanwhile >= 2, "{meanwhile} readings in a second of the three");
}

#[test]
fn a_load_that_went_silent_is_found_on_time_while_its_reports_still_wait() {
    // XBAR reports for two seconds and then hangs. The engine is more than two seconds behind by then. The silence
    // counts from the moment the load's last line came, and not from the moment the engine got to it.
    let runs = new_folder("lost_flood_then_silent");
    let out = test("xbar --keep-going --for 60", &runs, &format!("{},hang@2.3", a_flood_of(100))).env("STRESS_HANG_SECS", "3").env("LD_PRELOAD", preloaded(&runs, SLOW_FILES)).output().unwrap();
    assert!(out.status.code() == Some(1) && printed(&out).contains(": it stopped responding."), "{}", printed(&out));
    let file = lines(&run_files(&runs)[0]);
    let at = |kind: &str| file.iter().find(|line| line["type"] == kind).unwrap_or_else(|| panic!("no {kind}"))["t"].as_f64().unwrap();
    // It said its last word 2.3 seconds after its start, and three seconds of silence are the limit here.
    let found = at("load_hung") - at("load_start");
    assert!(found < 6.5, "XBAR went silent 2.3 s after its start, and is called hung {found:.1} s after it");
}

/// A library that is loaded before the system's own and holds up the printing of the first status line, ten seconds
/// into a test, for two seconds, as a console does while text is selected in it.
const A_SLOW_STATUS_LINE: &str = r#"
use std::ffi::{c_int, c_long, c_void};
extern "C" { fn syscall(number: c_long, ...) -> c_long; }
#[no_mangle]
pub unsafe extern "C" fn write(to: c_int, what: *const c_void, bytes: usize) -> isize {
    if to == 1 && std::slice::from_raw_parts(what as *const u8, bytes).starts_with(b"     0:10 ") { std::thread::sleep(std::time::Duration::from_secs(2)); }
    syscall(NUMBER, to, what, bytes) as isize
}
"#;

#[test]
fn a_report_that_waited_while_the_engine_was_held_up_does_not_get_that_time_added() {
    // The engine is held up from ten seconds into the test to twelve, and SYS reports wrong data meanwhile. That
    // report is the first thing the engine comes to afterwards. The status line is the one place where a test can
    // hold the engine up so that this is certain, which is why this test takes twelve seconds.
    let runs = new_folder("lost_held_up_first");
    let out = test("sys", &runs, "sys=error@10.6").env("LD_PRELOAD", preloaded(&runs, A_SLOW_STATUS_LINE)).output().unwrap();
    assert!(out.status.code() == Some(1) && printed(&out).contains(": wrong data."), "{}", printed(&out));
    let file = lines(&run_files(&runs)[0]);
    let of = |kind: &str, field: &str| file.iter().find(|line| line["type"] == kind).unwrap_or_else(|| panic!("no {kind}"))[field].as_f64().unwrap();
    assert!(of("test_error", "after_secs") < 11.3, "SYS reported wrong data 10.6 s into the test, and the error is said after {} s", of("test_error", "after_secs"));
    assert!(of("held_up", "secs") >= 1.9, "{file:?}");
}

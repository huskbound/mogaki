//! Reads run files as they are when a run goes on, when it has ended and in the list, and compares: files of pretend
//! loads, which the first test makes, and files that real loads wrote. Those are in `win/runs`, where the Windows
//! program saves them (not in the repository), or in the folder named by `STRESS_SAVED_RUNS`. Without any, the
//! second test passes and prints a note. Run it with `--nocapture` to see the list.

mod common;

use serde_json::Value;
use std::path::{Path, PathBuf};
use mogaki::history::{Folder, State};
use mogaki::run::{Column, Run};
use mogaki::test::Load;
use mogaki::text::{clock, Outcome, THE_TEST};

/// The tests that make the files, each with its pretend loads' script and its exit code.
const MADE: [(&str, &str, i32); 14] = [
    ("combined --for 3", "xbar=", 0),
    ("core --for 2", "core=segment@0.2", 0),
    ("combined --for 2", "sys=unavailable;video=shortage@1", 0),
    ("combined --for 2", "video-ref=unreproducible@0.1", 0),
    ("xbar", "xbar=unavailable", 2),
    ("combined", "sys=error@1.6;xbar=late@0", 1),
    ("video", "video=driver@1.2", 1),
    ("sys", "sys=crash@0.7", 1),
    ("combined", "video-ref=crash@0.1", 1),
    ("combined", "xbar=ready@1;sys=error@0.3", 1),
    ("sys --keep-going --for 2", "sys=error@0.4,error@0.8", 3),
    ("combined --keep-going --for 2", "sys=error@0.1;video=error@0.6,shortage@1.2;xbar=ready@0.4", 3),
    ("combined --keep-going", "sys=error@0.4,error@0.8,late@0;xbar=driver@1.6", 1),
    ("combined --keep-going", "sys=error@0.4;xbar=error@0.8,crash@1.3", 1),
];

#[test]
fn runs_of_pretend_loads_read_to_the_result_they_end_with() {
    let folder = common::new_folder("saved_runs_made");
    let started: Vec<_> = MADE.iter().map(|(test, fake, _)| {
        common::mogaki().args(test.split_whitespace()).arg("--runs").arg(&folder).env("STRESS_FAKE", fake).stdout(std::process::Stdio::piped()).spawn().unwrap()
    }).collect();
    for (child, (test, fake, code)) in started.into_iter().zip(MADE) {
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{test}, {fake}: {}", String::from_utf8_lossy(&out.stdout));
    }
    // A run that was cut off after its first readings, and one in the moment before its last line.
    let files = mogaki::history::run_files(&folder);
    // A file's name begins with the start of its run, to the second, as the file itself says it.
    for file in &files {
        let (name, run) = (file.file_name().unwrap().to_str().unwrap(), Run::from_file(file).unwrap());
        let in_the_name = format!("{}-{}-{} {}:{}:{}", &name[4..8], &name[8..10], &name[10..12], &name[13..15], &name[15..17], &name[17..19]);
        assert_eq!(in_the_name, run.started, "{name}");
    }
    for (name, end) in [("cut_off", "\"type\":\"sample\""), ("without_its_end", "\"type\":\"run_end\"")] {
        for file in &files {
            let text = std::fs::read_to_string(file).unwrap();
            let kept = text.lines().take_while(|line| !line.contains(end)).chain(text.lines().find(|line| name == "cut_off" && line.contains(end))).collect::<Vec<_>>().join("\n");
            let started = file.file_name().unwrap().to_str().unwrap()[..19].to_string();
            let nth = files.iter().position(|other| other == file).unwrap();
            std::fs::write(folder.join(format!("{started}_{name}{nth}.jsonl")), kept).unwrap();
        }
    }
    assert_eq!(read_all(&folder), 3 * MADE.len());
}

#[test]
fn saved_runs_read_to_the_result_they_end_with() {
    let named = std::env::var_os("STRESS_SAVED_RUNS").map(PathBuf::from);
    let read = read_all(&named.clone().unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("win/runs")));
    assert!(read > 0 || named.is_none(), "no saved runs in {named:?}");
}

/// Reads every run file in this folder and returns how many there are.
fn read_all(folder: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(folder) else {
        println!("No saved runs in {}: nothing to read.", folder.display());
        return 0;
    };
    let mut files: Vec<PathBuf> = entries.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().is_some_and(|e| e == "jsonl")).collect();
    files.sort();
    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let lines: Vec<Value> = std::fs::read_to_string(path).unwrap().lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        let end = lines.iter().rposition(|l| l["type"] == "run_end");

        // Read up to its last line, like a run that is still going on.
        let mut run = Run::default();
        lines[..end.unwrap_or(lines.len())].iter().for_each(|line| run.take(line));
        assert!(!run.ended(), "{name}");
        let counted_live: Vec<(String, f64)> = run.loads.iter().map(|row| (row.load.key().to_string(), row.tested_secs)).collect();
        let Some(end_at) = end else {
            run.closed();
            // Its result is that it didn't finish, or the errors found before the cut.
            let outcome = run.outcome.clone().expect("an outcome");
            assert!(!run.finished && matches!(outcome, Outcome::Unfinished { .. } | Outcome::Error { .. } | Outcome::Counted { finished: false, .. }), "{name}: {outcome:?}");
            let with_variables = run.modified().map(|set| format!("\n{set}")).unwrap_or_default();
            assert_eq!(shown(path), (format!("{}{with_variables}", outcome.text()), Some(outcome.exit_code())), "{name}");
            continue;
        };
        lines[end_at..].iter().for_each(|line| run.take(line));
        run.closed();
        let (end, outcome) = (&lines[end_at], run.outcome.clone().expect("an outcome"));
        // The program shows the run with the same text, and with the exit code of its test.
        let with_variables = run.modified().map(|set| format!("\n{set}")).unwrap_or_default();
        assert_eq!(shown(path), (format!("{}{with_variables}", outcome.text()), Some(outcome.exit_code())), "{name}");
        println!("{name:<40} {:<10} {:>8}  peak {:>4.0} / {:>4.0} MHz  {:>6} readings  {}", run.test, run.test_secs().map(clock).unwrap_or_default(), run.highest.core_mhz.unwrap_or(0.0), run.highest.video_mhz.unwrap_or(0.0), run.series.len(), outcome.text().replace('\n', " | "));

        assert_eq!(run.series.len(), lines.iter().filter(|l| l["type"] == "sample").count(), "{name}");
        // The time tested that is counted while the run goes on matches what the engine writes at the end, to within
        // 1.5 seconds.
        for (load, live) in &counted_live {
            if let Some(saved) = end["tested_secs"][load].as_f64() {
                assert!((live - saved).abs() <= 1.5, "{name}: {load} ran {saved} s by the run file and {live:.1} s as counted from its lines");
            }
        }
        match end["result"].as_str().unwrap() {
            "error" => {
                let Outcome::Error { load, detail, during, after_secs, counted, .. } = &outcome else { panic!("{name}: {outcome:?}") };
                assert_eq!((Some(load.key()), Some(*after_secs)), (end["load"].as_str(), end["after_secs"].as_f64()), "{name}");
                assert_eq!(!detail.is_empty(), lines.iter().any(|l| l["type"] == "test_error"), "{name}: what the load saw is in the result");
                // There is a mark for every report of wrong data: those counted before the error that ended the test,
                // that error itself, and those found while the loads were being stopped. The error that ended the
                // test has its own mark if it was of another kind, or if its load hadn't reported wrong data.
                let reports: Vec<&Value> = lines[..end_at].iter().filter(|l| l["type"] == "error" || l["type"] == "counted").collect();
                let reported = end["kind"] == "wrong_data" && reports.iter().any(|l| l["load"] == end["load"]);
                assert_eq!(run.marks.len(), reports.len() + usize::from(!reported), "{name}");
                // The result names what was counted before the error.
                let before = lines.iter().position(|l| l["type"] == "test_error").unwrap_or(end_at);
                let times = |load: &str| lines[..before].iter().filter(|l| l["type"] == "counted" && l["load"] == load).count();
                assert_eq!(counted.iter().map(|counted| (counted.load, counted.times as usize)).collect::<Vec<_>>(), run.loads.iter().map(|row| (row.load, times(row.load.key()))).filter(|(_, times)| *times > 0).collect::<Vec<_>>(), "{name}");
                // An error can come before the test began.
                assert_eq!(run.test_secs().is_some(), during == THE_TEST, "{name}: {during}");
                let seen = run.test_secs().unwrap_or(*after_secs);
                assert!((seen - after_secs).abs() <= 1.0, "{name}: the error came {after_secs} s into the test by the run file, {seen:.1} s as read");
            }
            "errors_counted" => {
                let Outcome::Counted { loads: counted, finished: true, .. } = &outcome else { panic!("{name}: {outcome:?}") };
                for counted in counted {
                    assert_eq!(Some(counted.times as u64), end["counted"][counted.load.key()].as_u64(), "{name}");
                }
                assert_eq!(run.marks.len(), counted.iter().map(|counted| counted.times as usize).sum::<usize>(), "{name}");
            }
            "no_errors" => assert_eq!(outcome.headline(), "No Errors Found", "{name}"),
            "nothing_ran" => assert_eq!(outcome.headline(), "Nothing Ran", "{name}"),
            other => assert_eq!(outcome, Outcome::Other(other.to_string()), "{name}"),
        }
    }
    println!("{} saved runs read.", files.len());

    // In the list each run has the result that its file gives. None is missing, and none counts as still going on.
    let listed = Folder::default().list(folder, |_| {});
    let named = |path: &PathBuf| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("run_"));
    assert_eq!(listed.len(), files.iter().filter(|path| named(path)).count());
    for entry in &listed {
        let run = Run::from_file(&entry.path).unwrap();
        let name = entry.path.display();
        assert_eq!(entry.state, State::Ended(run.outcome.clone().expect("an outcome")), "{name}");
        assert_eq!((entry.tested_secs, entry.highest_mhz), (run.test_secs(), Load::ALL.map(|load| run.highest.of(Column::clock_of(load)))), "{name}");
        assert!(entry.started.len() == 19 && !entry.test.is_empty(), "{name}: started {:?}, test {:?}", entry.started, entry.test);
    }
    assert!(listed.windows(2).all(|pair| pair[0].started >= pair[1].started), "newest first");
    files.len()
}

/// What `mogaki show` prints for a run file, and its exit code.
fn shown(path: &PathBuf) -> (String, Option<i32>) {
    let out = common::mogaki().arg("show").arg(path).output().unwrap();
    (String::from_utf8_lossy(&out.stdout).trim_end().to_string(), out.status.code())
}

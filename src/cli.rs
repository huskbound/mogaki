//! The command line. Without arguments the program opens its GUI (gui/). With them it is a command: it asks no
//! questions, prints text or JSON lines, and also returns the result as its exit code.
//!
//! `mogaki <test>` runs a test until it is stopped or finds an error. `--for` stops it after a set time and
//! `--keep-going` is the GUI's "Stop on error" switched off: wrong data is counted and the test goes on.
//! `mogaki runs` lists the saved runs and `mogaki show <run file>` prints one run's result again.
//! `mogaki help variables` lists the environment variables (`crate::variables`).
//!
//! `--lines` prints JSON lines instead of text. A test prints the lines of its run file as it saves them, and the GUI
//! starts its engine that way. `mogaki load <name>` is one load, which the engine starts as a separate process.

use crate::engine::{self, Options, Report};
use crate::history::{Entry, Folder, State};
use crate::loads;
use crate::variables;
use crate::test::{Load, Test};
use crate::text::{clock, json_line, thousands, Outcome};
use serde_json::{json, Value};
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};

const TITLE: &str = concat!("Mogaki ", env!("CARGO_PKG_VERSION"), ": stress test for the core, XBAR, SYS and video clocks");

const HELP: &str = "  mogaki                    the GUI
  mogaki core               a test: it runs until it is stopped or finds an error
  mogaki combined             XBAR, SYS and Video together
  mogaki xbar
  mogaki sys
  mogaki video
  mogaki runs               the saved runs, newest first
  mogaki show <run file>    a saved run's result
  mogaki help variables     the environment variables, which are for testing the program itself

  --for <seconds>     with a test: stop it after this long
  --keep-going        with a test: count errors instead of stopping at the first
  --runs <folder>     where runs are saved and listed, instead of the folder runs next to the program
  --lines             JSON lines instead of text. A test prints the lines of its run file as it saves them,
                      and without --for it stops when its input closes

Ctrl+C stops a test. In PowerShell, start one like this:
  .\\mogaki core | Out-Host

Exit code: 0 no errors found, 1 error found, 2 nothing ran, 3 errors counted.
With show also: 4 the run didn't finish, or its result isn't known to this version,
5 the run is going on. With show and runs: 66 the file or folder couldn't be read.
64 the command line wasn't understood.";

/// Prints a line, and ignores it if the reader is gone.
macro_rules! say {
    ($($arg:tt)*) => {
        crate::text::say(format_args!($($arg)*))
    };
}

const VARIABLES: &str = "Environment variables. None is needed to test a card: they are for testing the program itself, and
for reproducing on one card what another would get. A run names every one that was set for it, in its file's
first line and with its result.";

/// A saved run is going on: a program is writing its file.
pub const EXIT_GOING_ON: i32 = 5;
/// The command line wasn't understood.
pub const EXIT_NOT_UNDERSTOOD: i32 = 64;
/// The run file, or the folder with the runs, couldn't be read.
pub const EXIT_NOT_READ: i32 = 66;

/// What the command line asks for.
enum Asked {
    /// The GUI.
    Gui,
    Test(Test, Options),
    Runs { lines: bool },
    Show { file: PathBuf, lines: bool },
    Help,
    /// The list of the environment variables.
    Variables,
}

/// Does what the command line asks for and ends the program. It returns only for the GUI, which opens without
/// arguments or with only `--runs`.
pub fn command() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.is_empty() {
        crate::crash::note_panics();
        return;
    }
    if args[0] == "load" {
        // One of the loads, started by the engine in its own process.
        let args: Vec<String> = args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
        loads::run(args.get(1).map(String::as_str).unwrap_or(""), args.get(2..).unwrap_or(&[]));
    }
    crate::os::use_the_callers_console();
    let (asked, runs) = match parse(&args) {
        Ok(asked) => asked,
        Err(problem) => {
            complain(&format!("{TITLE}\n{problem}\n\n{HELP}"));
            std::process::exit(EXIT_NOT_UNDERSTOOD);
        }
    };
    let named = runs.is_some();
    if let Some(folder) = runs {
        engine::keep_runs_in(folder);
    }
    crate::crash::note_panics();
    std::process::exit(match asked {
        Asked::Gui => return,
        Asked::Help => {
            say!("{TITLE}\n\n{HELP}");
            0
        }
        Asked::Variables => {
            say!("{TITLE}\n\n{VARIABLES}\n\n{}", variables::list());
            0
        }
        Asked::Test(test, options) => {
            if options.report == Report::Text {
                say!("{TITLE}");
            }
            engine::run(&test, options)
        }
        Asked::Runs { lines } => list(lines, named),
        Asked::Show { file, lines } => show(&file, lines),
    })
}

/// Reads the command line: what it asks for, and the folder it names for the runs. Options may come before or
/// after the other arguments. An option that doesn't apply is an error: `mogaki --for 60`, without a test, would
/// otherwise open a window that waits for a click.
fn parse(args: &[OsString]) -> Result<(Asked, Option<PathBuf>), String> {
    let (mut for_secs, mut runs) = (None, None);
    // The name of a folder or a file may not be valid Unicode. Everything else has to be.
    let (mut words, mut options): (Vec<&OsStr>, Vec<&str>) = (Vec::new(), Vec::new());
    let mut rest = args.iter().map(OsString::as_os_str);
    while let Some(arg) = rest.next() {
        let option = match arg.to_str() {
            Some("help" | "--help" | "-h" | "/?") => return Ok((if rest.next().is_some_and(|next| next == "variables") { Asked::Variables } else { Asked::Help }, None)),
            Some(option) if option.starts_with("--") => option,
            _ => {
                words.push(arg);
                continue;
            }
        };
        if options.contains(&option) {
            return Err(format!("{option} is given twice."));
        }
        match option {
            "--for" => for_secs = Some(rest.next().and_then(|secs| secs.to_str()?.parse::<f64>().ok()).filter(|secs| secs.is_finite() && *secs >= 0.0).ok_or("--for needs a number of seconds.")?),
            "--runs" => runs = Some(rest.next().filter(|folder| !folder.is_empty() && !folder.to_string_lossy().starts_with("--")).map(PathBuf::from).ok_or("--runs needs a folder.")?),
            "--keep-going" | "--lines" => {}
            _ => return Err(format!("Unknown option {option}.")),
        }
        options.push(option);
    }
    let has = |option: &str| options.contains(&option);
    // The first option that is none of these.
    let other_than = |allowed: &[&str]| options.iter().find(|option| !allowed.contains(option)).copied();
    let texts: Vec<String> = words.iter().map(|word| word.to_string_lossy().into_owned()).collect();
    let asked = match texts.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => match other_than(&["--runs"]) {
            Some(option) => return Err(format!("{option} needs a test.")),
            None => Asked::Gui,
        },
        ["runs"] => match other_than(&["--runs", "--lines"]) {
            Some(option) => return Err(format!("{option} can't be used with runs.")),
            None => Asked::Runs { lines: has("--lines") },
        },
        ["show"] => return Err("show needs a run file.".to_string()),
        ["show", _] => match other_than(&["--lines"]) {
            Some(option) => return Err(format!("{option} can't be used with show.")),
            None => Asked::Show { file: PathBuf::from(words[1]), lines: has("--lines") },
        },
        [name] => {
            let test = Test::named(name).ok_or(format!("Unknown test {name}."))?;
            Asked::Test(test, Options { report: if has("--lines") { Report::Lines } else { Report::Text }, stop_on_error: !has("--keep-going"), for_secs })
        }
        ["show", _, ref more @ ..] | [_, ref more @ ..] => return Err(format!("Too many arguments: {}.", more.join(" "))),
    };
    Ok((asked, runs))
}

/// Prints what went wrong to stderr.
fn complain(what: &str) {
    let _ = writeln!(std::io::stderr(), "{what}");
}

/// `mogaki runs`: the runs of the folder, newest first, as on the window's History page. A folder that was named
/// has to exist. The usual one doesn't until the first run.
fn list(lines: bool, named: bool) -> i32 {
    let folder = engine::runs_folder();
    if let Some(e) = std::fs::read_dir(&folder).err().filter(|e| named || e.kind() != std::io::ErrorKind::NotFound) {
        complain(&format!("{} couldn't be read: {e}.", folder.display()));
        return EXIT_NOT_READ;
    }
    let entries = Folder::default().list(&folder, |_| {});
    if lines {
        entries.iter().for_each(|entry| say!("{}", json_line(&as_json(entry))));
        return 0;
    }
    if entries.is_empty() {
        say!("No runs in {}", folder.display());
        return 0;
    }
    let tested = |entry: &Entry| entry.tested_secs.map(clock).unwrap_or_default();
    // A column is as wide as what it has, within reason.
    let width = |of: &dyn Fn(&Entry) -> String| entries.iter().map(|entry| of(entry).chars().count()).max().unwrap_or(0).clamp(8, 20);
    let (test_width, tested_width) = (width(&|entry| entry.test.clone()), width(&tested));
    say!("{:<19}  {:<test_width$}  {:>tested_width$}  {:<15}  Result", "Started", "Test", "Tested", "Highest clock");
    for entry in &entries {
        let highest = entry.highest_clock().map(|(load, mhz)| format!("{:<5} {:>5} MHz", load.name(), thousands(mhz, 0))).unwrap_or_default();
        let modified = entry.modified().map(|set| format!("   {set}")).unwrap_or_default();
        say!("{:<19}  {:<test_width$}  {:>tested_width$}  {highest:<15}  {}{modified}", entry.started, entry.test, tested(entry), in_a_list(entry));
    }
    let n = entries.len();
    say!("{} {} in {}", thousands(n as f64, 0), if n == 1 { "run" } else { "runs" }, folder.display());
    0
}

/// `mogaki show <run file>`: the run's result and exit code, the same as its test had.
fn show(file: &Path, lines: bool) -> i32 {
    let entry = Entry::of_file(file);
    if lines {
        say!("{}", json_line(&as_json(&entry)));
    }
    match &entry.state {
        State::Ended(outcome) => {
            if !lines {
                say!("{}", outcome.text());
                if let Some(set) = entry.modified() {
                    say!("{set}");
                }
            }
            outcome.exit_code()
        }
        State::Running => {
            if !lines {
                say!("This run is going on.");
            }
            EXIT_GOING_ON
        }
        State::Unreadable(why) => {
            if !lines {
                complain(&format!("{} couldn't be read: {why}.", file.display()));
            }
            EXIT_NOT_READ
        }
    }
}

/// The result of a run in a few words, for the list.
fn in_a_list(entry: &Entry) -> String {
    match &entry.state {
        State::Ended(outcome) => outcome.in_a_list(),
        State::Running => "Running".to_string(),
        State::Unreadable(_) => "Couldn't be read".to_string(),
    }
}

/// A run as one JSON object: what `mogaki runs --lines` prints for each run, and `mogaki show --lines` for one.
fn as_json(entry: &Entry) -> Value {
    let mut line = json!({"path": entry.path.display().to_string(), "started": entry.started, "test": entry.test_name()});
    match &entry.state {
        State::Ended(outcome) => {
            line["state"] = json!("ended");
            line["result"] = json!(outcome.key());
            line["exit_code"] = json!(outcome.exit_code());
            line["summary"] = json!(outcome.in_a_list());
            line["text"] = json!(outcome.text());
            line["finished"] = json!(entry.finished);
            if let Outcome::Error { load, kind, during, after_secs, .. } = outcome {
                (line["load"], line["kind"]) = (json!(load.key()), json!(kind.key()));
                (line["during"], line["after_secs"]) = (json!(during), json!(after_secs));
            }
            // How many times each load reported wrong data and the test went on.
            if let Outcome::Counted { loads: counted, .. } | Outcome::Error { counted, .. } = outcome {
                if !counted.is_empty() {
                    line["counted"] = counted.iter().map(|counted| (counted.load.key().to_string(), json!(counted.times))).collect::<serde_json::Map<String, Value>>().into();
                }
            }
            // How long each load ran, and why one was left out.
            line["tested"] = entry.loads.iter().map(|load| (load.load.key().to_string(), json!(load.tested_secs))).collect::<serde_json::Map<String, Value>>().into();
            line["left_out"] = entry.loads.iter().filter_map(|load| Some((load.load.key().to_string(), json!(load.left_out?.key())))).collect::<serde_json::Map<String, Value>>().into();
        }
        State::Running => line["state"] = json!("running"),
        State::Unreadable(why) => {
            line["state"] = json!("unreadable");
            line["why"] = json!(why);
        }
    }
    if let Some(secs) = entry.tested_secs {
        line["tested_secs"] = json!(secs);
    }
    for load in Load::ALL {
        if let Some(mhz) = entry.highest_mhz[load.index()] {
            line[format!("highest_{}_mhz", load.key())] = json!(mhz);
        }
    }
    // Those of a file that wasn't read aren't known.
    if matches!(entry.state, State::Ended(_)) {
        line["variables"] = entry.variables.iter().map(|(name, value)| (name.clone(), json!(value))).collect::<serde_json::Map<String, Value>>().into();
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(words: &str) -> Result<(Asked, Option<PathBuf>), String> {
        parse(&words.split_whitespace().map(OsString::from).collect::<Vec<_>>())
    }

    #[test]
    fn a_test_takes_its_options_before_or_after_its_name() {
        for words in ["core --for 90 --keep-going --lines --runs kept", "--runs kept --lines core --keep-going --for 90"] {
            let Ok((Asked::Test(test, options), runs)) = asked(words) else { panic!("{words}") };
            assert_eq!((test.name, options, runs), ("core", Options { report: Report::Lines, stop_on_error: false, for_secs: Some(90.0) }, Some(PathBuf::from("kept"))), "{words}");
        }
        let Ok((Asked::Test(test, options), None)) = asked("xbar") else { panic!() };
        assert_eq!((test.name, options), ("xbar", Options { report: Report::Text, stop_on_error: true, for_secs: None }));
    }

    #[test]
    fn only_the_runs_folder_goes_with_the_window() {
        assert!(matches!(asked("--runs kept"), Ok((Asked::Gui, Some(folder))) if folder == *"kept"));
        // Without a test these would otherwise open the window.
        assert_eq!(asked("--for 60").err().unwrap(), "--for needs a test.");
        assert_eq!(asked("--lines").err().unwrap(), "--lines needs a test.");
        assert_eq!(asked("--keep-going --runs kept").err().unwrap(), "--keep-going needs a test.");
    }

    #[test]
    fn the_runs_are_listed_and_one_is_shown() {
        assert!(matches!(asked("runs"), Ok((Asked::Runs { lines: false }, None))));
        assert!(matches!(asked("runs --lines --runs kept"), Ok((Asked::Runs { lines: true }, Some(_)))));
        assert!(matches!(asked("--lines show run.jsonl"), Ok((Asked::Show { file, lines: true }, None)) if file == *"run.jsonl"));
        assert_eq!(asked("runs --for 5").err().unwrap(), "--for can't be used with runs.");
        assert_eq!(asked("show run.jsonl --runs kept").err().unwrap(), "--runs can't be used with show.");
        assert_eq!(asked("show").err().unwrap(), "show needs a run file.");
    }

    #[test]
    fn what_is_not_understood_is_said() {
        assert_eq!(asked("nonsense").err().unwrap(), "Unknown test nonsense.");
        assert_eq!(asked("xbar 180").err().unwrap(), "Too many arguments: 180.");
        assert_eq!(asked("show a.jsonl b.jsonl c.jsonl").err().unwrap(), "Too many arguments: b.jsonl c.jsonl.");
        assert_eq!(asked("core --nonsense x").err().unwrap(), "Unknown option --nonsense.");
        assert_eq!(asked("core --for").err().unwrap(), "--for needs a number of seconds.");
        assert_eq!(asked("core --for long").err().unwrap(), "--for needs a number of seconds.");
        assert_eq!(asked("core --for -5").err().unwrap(), "--for needs a number of seconds.");
        assert_eq!(asked("core --runs").err().unwrap(), "--runs needs a folder.");
        // The folder was left out.
        assert_eq!(asked("core --runs --lines").err().unwrap(), "--runs needs a folder.");
        assert_eq!(asked("core --for 5 --for 6").err().unwrap(), "--for is given twice.");
        assert!(parse(&["core", "--runs", ""].map(OsString::from)).is_err());
        for words in ["help", "--help", "-h", "/?", "core --help"] {
            assert!(matches!(asked(words), Ok((Asked::Help, None))), "{words}");
        }
        assert!(matches!(asked("help variables"), Ok((Asked::Variables, None))));
    }
}

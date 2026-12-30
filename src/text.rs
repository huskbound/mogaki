//! The texts that a run is reported in, on the command line and in the GUI. They are made from what the run file has,
//! so a saved run reads the same as it did live. What a load or the driver said at length is only in the run file.

use crate::os::CtrlC;
use crate::test::Load;

/// The name of the test itself in a run file's `during`. Anything else there came before the test began.
pub const THE_TEST: &str = "the test";
/// A load that was left out before it ran this long doesn't count as having run.
pub const WORTH_REPORTING_SECS: f64 = 60.0;

/// What kind of error ended a test.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ErrorKind {
    WrongData,
    DriverError,
    Crashed,
    Hung,
}

impl ErrorKind {
    /// The name in run files.
    pub fn key(self) -> &'static str {
        match self {
            ErrorKind::WrongData => "wrong_data",
            ErrorKind::DriverError => "driver_error",
            ErrorKind::Crashed => "crashed",
            ErrorKind::Hung => "hung",
        }
    }

    pub fn from_key(key: &str) -> Option<ErrorKind> {
        [ErrorKind::WrongData, ErrorKind::DriverError, ErrorKind::Crashed, ErrorKind::Hung].into_iter().find(|kind| kind.key() == key)
    }

    /// In a few words, for a list of runs and for an error on the chart.
    pub fn words(self) -> &'static str {
        match self {
            ErrorKind::WrongData => "wrong data",
            ErrorKind::DriverError => "driver error",
            ErrorKind::Crashed => "ended unexpectedly",
            ErrorKind::Hung => "stopped responding",
        }
    }
}

/// Why a load was left out of a test. The loads and the engine choose one of these.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reason {
    /// The driver had no memory or no encoder session left.
    OutOfMemory,
    NoCard,
    CardNotSupported,
    DriverTooOld,
    NoVulkan,
    /// Any other failure at the start.
    CouldNotStart,
    /// The driver didn't answer when a video session was started, several times in a row.
    NotAnswering,
    /// The recordings that the load compares against didn't agree.
    NotRepeatable,
    TookTooLong,
    /// The load had to leave out most of its work, so it says nothing about the card.
    CouldNotCheck,
    /// The run file has a reason that this version of the program doesn't know.
    Unknown,
}

impl Reason {
    const NAMED: [Reason; 10] = [Reason::OutOfMemory, Reason::NoCard, Reason::CardNotSupported, Reason::DriverTooOld, Reason::NoVulkan, Reason::CouldNotStart, Reason::NotAnswering, Reason::NotRepeatable, Reason::TookTooLong, Reason::CouldNotCheck];

    /// The name in run files.
    pub fn key(self) -> &'static str {
        match self {
            Reason::OutOfMemory => "out_of_memory",
            Reason::NoCard => "no_card",
            Reason::CardNotSupported => "card_not_supported",
            Reason::DriverTooOld => "driver_too_old",
            Reason::NoVulkan => "no_vulkan",
            Reason::CouldNotStart => "could_not_start",
            Reason::NotAnswering => "not_answering",
            Reason::NotRepeatable => "not_repeatable",
            Reason::TookTooLong => "took_too_long",
            Reason::CouldNotCheck => "could_not_check",
            Reason::Unknown => "unknown",
        }
    }

    pub fn from_key(key: &str) -> Reason {
        Reason::NAMED.into_iter().find(|reason| reason.key() == key).unwrap_or(Reason::Unknown)
    }

    /// The words that follow "didn't run: ". None for an unknown reason.
    pub fn words(self) -> Option<&'static str> {
        Some(match self {
            Reason::OutOfMemory => "out of memory",
            Reason::NoCard => "no NVIDIA card was found",
            Reason::CardNotSupported => "this card isn't supported",
            Reason::DriverTooOld => "the driver is too old",
            Reason::NoVulkan => "Vulkan isn't available",
            Reason::CouldNotStart => "it couldn't start",
            Reason::NotAnswering => "the driver didn't answer",
            Reason::NotRepeatable => "its output wasn't repeatable",
            Reason::TookTooLong => "it took too long to prepare",
            Reason::CouldNotCheck => "it couldn't check its work",
            Reason::Unknown => return None,
        })
    }

    /// ": the reason", or nothing.
    pub fn after_colon(self) -> String {
        self.words().map(|words| format!(": {words}")).unwrap_or_default()
    }
}

/// One load of a test that ended without an error.
#[derive(Clone, PartialEq, Debug)]
pub struct LoadTime {
    pub load: Load,
    /// Seconds it ran in the test, ready and being checked.
    pub tested_secs: f64,
    /// Why it was left out, if it was.
    pub left_out: Option<Reason>,
}

impl LoadTime {
    /// "0:39", "didn't run: the reason" or "12:30, then stopped: the reason".
    pub fn words(&self) -> String {
        match self.left_out {
            Some(_) if self.for_a_while() => self.ran_until(),
            Some(reason) => format!("didn't run{}", reason.after_colon()),
            None => clock(self.tested_secs),
        }
    }

    /// Of a load that was left out: "12:30, then stopped: the reason", however short it ran.
    pub fn ran_until(&self) -> String {
        format!("{}, then stopped{}", clock(self.tested_secs), self.left_out.map(Reason::after_colon).unwrap_or_default())
    }

    /// Whether it ran for a second or more.
    fn for_a_while(&self) -> bool {
        self.tested_secs >= 1.0
    }

    fn ran(&self) -> bool {
        self.tested_secs > 0.0 && (self.left_out.is_none() || self.tested_secs >= WORTH_REPORTING_SECS)
    }
}

/// A load that reported wrong data in a test that went on, and how many times.
#[derive(Clone, PartialEq, Debug)]
pub struct Counted {
    pub load: Load,
    pub times: u32,
    pub tested_secs: f64,
}

/// How a run ended.
#[derive(Clone, PartialEq, Debug)]
pub enum Outcome {
    /// The test ended at its first error.
    Error {
        load: Load,
        kind: ErrorKind,
        /// What the load or the driver said, or how the load ended.
        detail: String,
        /// The step it happened in: `THE_TEST`, or the preparation that was running.
        during: String,
        /// Seconds into that step.
        after_secs: f64,
        /// The wrong data that was counted before it ("Stop on error" switched off).
        counted: Vec<Counted>,
    },
    /// The test counted wrong data until it was stopped ("Stop on error" switched off).
    Counted {
        loads: Vec<Counted>,
        /// The loads that were left out.
        left_out: Vec<LoadTime>,
        /// False if the run was cut off: its file has the errors and no end.
        finished: bool,
    },
    /// The test was stopped, or nothing was left to run, and no error was seen.
    NoErrors(Vec<LoadTime>),
    /// The run file has no end. The PC probably crashed or restarted during the run.
    Unfinished {
        /// Seconds from the test's start to the last line that was saved. None if the test hadn't begun.
        test_secs: Option<f64>,
    },
    /// The run file ends with a result that this version of the program doesn't know.
    Other(String),
}

impl Outcome {
    /// Whether any load ran long enough to count. If none did, the result is Nothing Ran.
    pub fn anything_ran(loads: &[LoadTime]) -> bool {
        loads.iter().any(LoadTime::ran)
    }

    /// The first line.
    pub fn headline(&self) -> String {
        match self {
            Outcome::Error { load, kind, during, after_secs, .. } => {
                let when = if during == THE_TEST { format!("after {}", clock(*after_secs)) } else { "before the test began".to_string() };
                let what = match kind {
                    ErrorKind::WrongData => "wrong data.",
                    ErrorKind::DriverError => "the driver reported an error.",
                    ErrorKind::Crashed => "it ended unexpectedly.",
                    ErrorKind::Hung => "it stopped responding.",
                };
                format!("Error in {} {when}: {what}", load.name())
            }
            Outcome::Counted { loads, .. } => loads.first().map(counted_words).unwrap_or_default(),
            Outcome::NoErrors(loads) => if Outcome::anything_ran(loads) { "No Errors Found" } else { "Nothing Ran" }.to_string(),
            Outcome::Unfinished { .. } => DID_NOT_FINISH.to_string(),
            Outcome::Other(_) => "Unknown result".to_string(),
        }
    }

    /// The result in a few words, for a list of runs.
    pub fn in_a_list(&self) -> String {
        match self {
            Outcome::Error { load, kind, .. } => format!("Error in {}: {}", load.name(), kind.words()),
            Outcome::Counted { loads, left_out, finished } => {
                let errors = loads.iter().map(|counted| format!("Errors in {}: wrong data {}", counted.load.name(), times(counted.times))).collect::<Vec<_>>().join(", ");
                with_notes(errors, left_out, |l| l.for_a_while() || found(loads, l.load), *finished)
            }
            Outcome::NoErrors(loads) if Outcome::anything_ran(loads) => with_notes("No Errors Found".to_string(), loads, LoadTime::for_a_while, true),
            Outcome::NoErrors(_) => "Nothing Ran".to_string(),
            Outcome::Unfinished { .. } => "Didn't finish".to_string(),
            Outcome::Other(_) => "Unknown result".to_string(),
        }
    }

    /// The lines under the first one.
    pub fn details(&self) -> Vec<String> {
        match self {
            Outcome::Error { counted, .. } => counted.iter().map(counted_words).collect(),
            Outcome::Unfinished { .. } | Outcome::Other(_) => Vec::new(),
            Outcome::Counted { loads, left_out, finished } => {
                let left_out = left_out.iter().map(|l| format!("{:<6} {}", l.load.name(), if found(loads, l.load) { l.ran_until() } else { l.words() }));
                loads.iter().skip(1).map(counted_words).chain(left_out).chain((!finished).then(|| DID_NOT_FINISH.to_string())).collect()
            }
            Outcome::NoErrors(loads) => {
                let ran = Outcome::anything_ran(loads);
                // When nothing ran, only the loads with a reason are listed.
                loads.iter().filter(|l| ran || l.left_out.is_some()).map(|l| format!("{:<6} {}", l.load.name(), l.words())).collect()
            }
        }
    }

    /// The whole result, as a terminal shows it.
    pub fn text(&self) -> String {
        let indent = if matches!(self, Outcome::NoErrors(_)) { "  " } else { "" };
        std::iter::once(self.headline()).chain(self.details().into_iter().map(|line| format!("{indent}{line}"))).collect::<Vec<_>>().join("\n")
    }

    /// The exit code: 0 no errors found, 1 error found, 2 nothing ran, 3 errors counted. `mogaki show` gives the
    /// same for a saved run, and 4 for one that didn't finish or whose result isn't known to this version.
    pub fn exit_code(&self) -> i32 {
        match self {
            Outcome::Error { .. } => 1,
            Outcome::Counted { .. } => 3,
            Outcome::NoErrors(loads) if Outcome::anything_ran(loads) => 0,
            Outcome::NoErrors(_) => 2,
            Outcome::Unfinished { .. } | Outcome::Other(_) => 4,
        }
    }

    /// The result as the end of a run file names it.
    pub fn key(&self) -> &str {
        match self {
            Outcome::Error { .. } => "error",
            Outcome::Counted { .. } => "errors_counted",
            Outcome::NoErrors(loads) if Outcome::anything_ran(loads) => "no_errors",
            Outcome::NoErrors(_) => "nothing_ran",
            Outcome::Unfinished { .. } => "unfinished",
            Outcome::Other(result) => result,
        }
    }
}

/// For a run whose file has no end.
const DID_NOT_FINISH: &str = "This run didn't finish.";

/// Whether this load found wrong data. Then it did run, even if only for a moment.
fn found(counted: &[Counted], load: Load) -> bool {
    counted.iter().any(|counted| counted.load == load)
}

/// A result in a list of runs, followed by the loads that were left out, each of which `ran` or didn't, and whether
/// the run was cut off.
fn with_notes(result: String, loads: &[LoadTime], ran: impl Fn(&LoadTime) -> bool, finished: bool) -> String {
    let left_out = loads.iter().filter(|l| l.left_out.is_some()).map(|l| if ran(l) { format!("{} stopped after {}", l.load.name(), clock(l.tested_secs)) } else { format!("{} didn't run", l.load.name()) });
    in_brackets(result, left_out.chain((!finished).then(|| "didn't finish".to_string())).collect())
}

fn in_brackets(result: String, notes: Vec<String>) -> String {
    if notes.is_empty() { result } else { format!("{result} ({})", notes.join(", ")) }
}

fn counted_words(counted: &Counted) -> String {
    format!("Errors in {}: wrong data {} in {}.", counted.load.name(), times(counted.times), clock(counted.tested_secs))
}

/// The line under the result of a run that variables were set for (`crate::variables`), with their names. None
/// without any.
pub fn modified_test<S: AsRef<str>>(names: &[S]) -> Option<String> {
    (!names.is_empty()).then(|| format!("{MODIFIED_TEST}: {}", names.iter().map(AsRef::as_ref).collect::<Vec<_>>().join(", ")))
}

/// The same without the names, for the window's list.
pub const MODIFIED_TEST: &str = "Modified test";

/// For a `STRESS_…` name that the program doesn't have, such as a misspelt one.
pub fn not_a_variable(name: &str) -> String {
    format!("{name} isn't a variable of this program.")
}

/// Prints a line. Unlike `println!` it doesn't panic if the reader is gone, as in `mogaki runs | head -1`: a test
/// still has to stop its loads and finish its run file.
pub fn say(line: std::fmt::Arguments) {
    use std::io::Write;
    let _ = writeln!(std::io::stdout().lock(), "{line}");
}

/// A JSON line as it is printed: with every character outside ASCII as `\uXXXX`, and one beyond U+FFFF as a pair of
/// them, which is how JSON writes it. A reader of JSON gives back the characters. PowerShell reads what a program
/// prints in a code page of the system's language, where a path with such a character would arrive as another one.
pub fn json_line(line: &serde_json::Value) -> String {
    let mut printed = String::new();
    for c in line.to_string().chars() {
        if c.is_ascii() {
            printed.push(c);
        } else {
            c.encode_utf16(&mut [0; 2]).iter().for_each(|half| printed.push_str(&format!("\\u{half:04x}")));
        }
    }
    printed
}

/// "once", "3 times"
pub fn times(n: u32) -> String {
    if n == 1 { "once".to_string() } else { format!("{} times", thousands(n as f64, 0)) }
}

/// What a run file has in place of a card or a driver that isn't known.
pub const NOT_KNOWN: &str = "unknown";

/// "NVIDIA GeForce RTX 4080, driver 610.00". What the driver didn't report is shown as unknown:
/// "unknown card, driver 610.00", "NVIDIA GeForce RTX 4080, unknown driver". A part that the run hasn't reported yet
/// (an empty string) is left out.
pub fn card_and_driver(card: &str, driver: &str) -> String {
    card_words(card).into_iter().chain(driver_words(driver)).collect::<Vec<_>>().join(", ")
}

/// The card's part of that line: its name, or "unknown card". None if the run hasn't reported it yet.
pub fn card_words(card: &str) -> Option<String> {
    match card {
        "" => None,
        NOT_KNOWN => Some("unknown card".to_string()),
        name => Some(name.to_string()),
    }
}

/// The driver's part of that line: "driver 610.00", or "unknown driver". None if the run hasn't reported it yet.
pub fn driver_words(driver: &str) -> Option<String> {
    match driver {
        "" => None,
        NOT_KNOWN => Some("unknown driver".to_string()),
        version => Some(format!("driver {version}")),
    }
}

/// Printed once if Windows' event log has entries of the graphics driver from during the run. The run file has the
/// entries.
pub const WINDOWS_LOGGED: &str = "Windows logged a driver error.";
/// The window's status of a test that hasn't been started.
pub const NOT_STARTED: &str = "Not started";
/// The run file says why.
pub const NO_SENSORS: &str = "No sensor readings.";
/// How to stop a test that was started from the command line. Where Ctrl+C doesn't reach it, closing the terminal
/// does.
pub fn how_to_stop(ctrl_c: CtrlC) -> &'static str {
    match ctrl_c {
        CtrlC::Stops => "Ctrl+C stops.",
        CtrlC::EndsTheProgram => "Ctrl+C ends it without a result.",
        CtrlC::DoesNothing => "Closing the terminal stops it.",
    }
}
/// What a run is doing before and after its test.
pub const PREPARING: &str = "Preparing the test ...";
pub const CHECKING_THE_LOG: &str = "Checking the Windows event log ...";
pub const STOPPING: &str = "Stopping ...";

/// For a variable whose value it doesn't take. It is then treated as not set.
pub fn not_a_value(name: &str, value: &str) -> String {
    format!("{name}={value} isn't understood.")
}

/// For a run whose file couldn't be created, or that the disk had no room for. It goes on without being saved.
pub fn not_saved(folder: &str) -> String {
    format!("Couldn't save the run in {folder}.")
}

/// "XBAR + SYS + Video"
pub fn names(loads: &[Load]) -> String {
    loads.iter().map(|l| l.name()).collect::<Vec<_>>().join(" + ")
}

pub fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// 4025.3 -> "4,025"
pub fn thousands(x: f64, decimals: usize) -> String {
    let text = format!("{x:.decimals$}");
    let (whole, fraction) = text.split_once('.').map_or((text.as_str(), ""), |(w, f)| (w, f));
    let mut out = String::new();
    for (i, digit) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 && digit.is_ascii_digit() && out.ends_with(|c: char| c.is_ascii_digit()) {
            out.push(',');
        }
        out.push(digit);
    }
    if fraction.is_empty() { out } else { format!("{out}.{fraction}") }
}

/// 200 -> "3:20", 4000 -> "1:06:40"
pub fn clock(secs: f64) -> String {
    let s = secs.round() as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_well() {
        assert_eq!(thousands(4025.3, 0), "4,025");
        assert_eq!(thousands(155.46, 1), "155.5");
        assert_eq!(thousands(1234567.0, 0), "1,234,567");
        assert_eq!(thousands(999.0, 0), "999");
        assert_eq!(clock(200.0), "3:20");
        assert_eq!(clock(4000.0), "1:06:40");
    }

    #[test]
    fn an_error_names_the_part_the_time_and_the_kind_and_no_more() {
        let error = |kind, detail: &str, during: &str| Outcome::Error { load: Load::Sys, kind, detail: detail.to_string(), during: during.to_string(), after_secs: 133.0, counted: Vec::new() };
        assert_eq!(error(ErrorKind::WrongData, "3 flipped bits", THE_TEST).text(), "Error in SYS after 2:13: wrong data.");
        assert_eq!(error(ErrorKind::DriverError, "ERROR_DEVICE_LOST", THE_TEST).text(), "Error in SYS after 2:13: the driver reported an error.");
        assert_eq!(error(ErrorKind::Crashed, "exit code: 101", THE_TEST).text(), "Error in SYS after 2:13: it ended unexpectedly.");
        assert_eq!(error(ErrorKind::Hung, "it reported nothing for 20 seconds", "preparing the Video load").text(), "Error in SYS before the test began: it stopped responding.");
    }

    #[test]
    fn a_reason_is_one_of_a_few_and_short() {
        for reason in Reason::NAMED {
            assert_eq!(Reason::from_key(reason.key()), reason);
            let words = reason.words().expect("every reason a load can give has words");
            assert!(words.len() <= 30 && !words.ends_with('.') && !words.contains('('), "{words}");
        }
        // One that isn't known, as from another version, has no words.
        let unknown = Reason::from_key("another_reason");
        assert_eq!((unknown, unknown.words(), unknown.after_colon()), (Reason::Unknown, None, String::new()));
        assert_eq!(Reason::OutOfMemory.after_colon(), ": out of memory");
    }

    #[test]
    fn a_card_or_a_driver_that_is_not_known_is_called_unknown() {
        assert_eq!(card_and_driver("A card", "610.00"), "A card, driver 610.00");
        assert_eq!(card_and_driver("A card", NOT_KNOWN), "A card, unknown driver");
        assert_eq!(card_and_driver(NOT_KNOWN, "610.00"), "unknown card, driver 610.00");
        assert_eq!(card_and_driver(NOT_KNOWN, NOT_KNOWN), "unknown card, unknown driver");
        // Until a run has reported them, the line is empty.
        assert_eq!(card_and_driver("", ""), "");
        assert_eq!(card_and_driver("A card", ""), "A card");
    }

    #[test]
    fn a_stopped_test_lists_each_load() {
        let load = |load, tested_secs, left_out: Option<Reason>| LoadTime { load, tested_secs, left_out };
        let mixed = Outcome::NoErrors(vec![load(Load::Xbar, 39.0, None), load(Load::Sys, 0.0, Some(Reason::NoVulkan)), load(Load::Video, 750.0, Some(Reason::OutOfMemory))]);
        assert_eq!(mixed.text(), "No Errors Found\n  XBAR   0:39\n  SYS    didn't run: Vulkan isn't available\n  Video  12:30, then stopped: out of memory");
        assert_eq!(mixed.exit_code(), 0);
        // A load that was left out within its first minute doesn't count as having run.
        let nothing = Outcome::NoErrors(vec![load(Load::Xbar, 0.0, None), load(Load::Sys, 30.0, Some(Reason::NoCard))]);
        assert_eq!(nothing.text(), "Nothing Ran\n  SYS    0:30, then stopped: no NVIDIA card was found");
        assert_eq!(nothing.exit_code(), 2);
        // With a reason that isn't known, the load is named without one.
        let unknown = Outcome::NoErrors(vec![load(Load::Xbar, 39.0, None), load(Load::Sys, 0.0, Some(Reason::Unknown)), load(Load::Video, 750.0, Some(Reason::Unknown))]);
        assert_eq!(unknown.text(), "No Errors Found\n  XBAR   0:39\n  SYS    didn't run\n  Video  12:30, then stopped");
    }

    #[test]
    fn counted_errors_and_unfinished_runs_have_their_words() {
        let counted = Outcome::Counted { loads: vec![Counted { load: Load::Core, times: 1, tested_secs: 360.0 }, Counted { load: Load::Xbar, times: 4, tested_secs: 360.0 }], left_out: Vec::new(), finished: true };
        assert_eq!(counted.text(), "Errors in Core: wrong data once in 6:00.\nErrors in XBAR: wrong data 4 times in 6:00.");
        assert_eq!((times(999), times(1500), times(1234567)), ("999 times".to_string(), "1,500 times".to_string(), "1,234,567 times".to_string()));
        assert_eq!(Outcome::Unfinished { test_secs: Some(5000.0) }.text(), "This run didn't finish.");
        assert_eq!(Outcome::Unfinished { test_secs: None }.text(), "This run didn't finish.");
        assert_eq!(Outcome::Other("another_result".to_string()).text(), "Unknown result");
    }

    #[test]
    fn a_list_of_runs_has_each_result_in_a_few_words() {
        let error = |kind| Outcome::Error { load: Load::Video, kind, detail: "error 8".to_string(), during: THE_TEST.to_string(), after_secs: 70.0, counted: Vec::new() };
        assert_eq!(error(ErrorKind::WrongData).in_a_list(), "Error in Video: wrong data");
        assert_eq!(error(ErrorKind::DriverError).in_a_list(), "Error in Video: driver error");
        assert_eq!(error(ErrorKind::Crashed).in_a_list(), "Error in Video: ended unexpectedly");
        assert_eq!(error(ErrorKind::Hung).in_a_list(), "Error in Video: stopped responding");
        // What was counted before the error has its own lines under it, and the list has the error alone.
        let Outcome::Error { load, kind, detail, during, after_secs, .. } = error(ErrorKind::DriverError) else { unreachable!() };
        let counted = vec![Counted { load: Load::Xbar, times: 1, tested_secs: 70.0 }, Counted { load: Load::Video, times: 1500, tested_secs: 70.0 }];
        let error = Outcome::Error { load, kind, detail, during, after_secs, counted };
        assert_eq!(error.in_a_list(), "Error in Video: driver error");
        assert_eq!(error.text(), "Error in Video after 1:10: the driver reported an error.\nErrors in XBAR: wrong data once in 1:10.\nErrors in Video: wrong data 1,500 times in 1:10.");
        let load = |load, tested_secs, left_out: Option<Reason>| LoadTime { load, tested_secs, left_out };
        assert_eq!(Outcome::NoErrors(vec![load(Load::Xbar, 39.0, None), load(Load::Sys, 39.0, None)]).in_a_list(), "No Errors Found");
        // A load that was left out is named.
        let mixed = Outcome::NoErrors(vec![load(Load::Xbar, 800.0, None), load(Load::Sys, 0.0, Some(Reason::NoCard)), load(Load::Video, 750.0, Some(Reason::OutOfMemory))]);
        assert_eq!(mixed.in_a_list(), "No Errors Found (SYS didn't run, Video stopped after 12:30)");
        assert_eq!(Outcome::NoErrors(vec![load(Load::Xbar, 0.0, None), load(Load::Sys, 30.0, Some(Reason::NoCard))]).in_a_list(), "Nothing Ran");
        let counted = Outcome::Counted { loads: vec![Counted { load: Load::Core, times: 3, tested_secs: 360.0 }], left_out: Vec::new(), finished: true };
        assert_eq!(counted.in_a_list(), "Errors in Core: wrong data 3 times");
        // A load that found wrong data did run, even if only for a moment.
        let left_out = vec![load(Load::Xbar, 0.4, Some(Reason::OutOfMemory)), load(Load::Sys, 0.4, Some(Reason::OutOfMemory))];
        let counted = Outcome::Counted { loads: vec![Counted { load: Load::Xbar, times: 1, tested_secs: 0.4 }], left_out, finished: true };
        assert_eq!(counted.in_a_list(), "Errors in XBAR: wrong data once (XBAR stopped after 0:00, SYS didn't run)");
        assert_eq!(counted.text(), "Errors in XBAR: wrong data once in 0:00.\nXBAR   0:00, then stopped: out of memory\nSYS    didn't run: out of memory");
        assert_eq!(Outcome::Unfinished { test_secs: Some(5000.0) }.in_a_list(), "Didn't finish");
        assert_eq!(Outcome::Other("another_result".to_string()).in_a_list(), "Unknown result");
    }
}

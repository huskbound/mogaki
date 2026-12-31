//! What is known about a run, from the lines of its run file.
//!
//! A live run and a saved one are read the same way: the engine prints the lines that it saves, and they are taken
//! here one at a time. A result or a reason that isn't known here, such as one from another version's file, is shown
//! as unknown.

use crate::clocks::{Clock, LastSecond, AVERAGED_OVER};
use crate::os::DriverEvent;
use crate::test::{Load, Test};
use crate::text::{not_a_variable, not_a_value, Counted, ErrorKind, LoadTime, Outcome, Reason, CHECKING_THE_LOG, PREPARING, STOPPING, THE_TEST};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Where a load of the run stands.
#[derive(Clone, PartialEq, Debug)]
pub enum LoadState {
    /// Not started yet.
    Waiting,
    /// What it compares against is being recorded (the Video load, before the test).
    Preparing,
    /// Started, and not ready yet.
    Starting,
    Running,
    /// Left out of the run, with the reason. The other loads carry on.
    LeftOut(Reason),
    /// The error that ended the test was seen in this load.
    Error,
    /// It ended with the run.
    Stopped,
}

/// One load of the run's test.
#[derive(Clone, Debug)]
pub struct LoadRow {
    pub load: Load,
    pub state: LoadState,
    /// What the load said about itself when it was ready.
    pub info: String,
    /// Its latest speed, in `load.speed_unit()`.
    pub speed: Option<f64>,
    /// Seconds it has run in the test, ready and being checked.
    pub tested_secs: f64,
    /// How many times it reported wrong data. More than once only with "Stop on error" switched off.
    pub errors: u32,
    /// How many of these were counted, after which the test went on. The others ended it, or came after its end.
    pub counted: u32,
    /// How many times it was started again because the driver didn't answer.
    pub restarts: u32,
}

/// One reading of the card's sensors.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Reading {
    pub temp_c: Option<f64>,
    pub watts: Option<f64>,
    pub core_mhz: Option<f64>,
    pub mem_mhz: Option<f64>,
    pub video_mhz: Option<f64>,
    /// Why the card is limiting itself, as NVIDIA's bit flags (0 = it isn't).
    pub limit: Option<u64>,
    /// The card's performance state, 0 being the highest.
    pub pstate: Option<u32>,
    /// The XBAR and SYS clocks, by `Clock::index`: each the mean of its measurements in the last second. None for one
    /// that the run doesn't read, or didn't at this reading.
    pub measured_mhz: [Option<f64>; Clock::ALL.len()],
}

impl Reading {
    /// The reading's value in this column. None for a load's speed, which isn't a reading of the card, and
    /// for what wasn't read.
    pub fn of(&self, column: Column) -> Option<f64> {
        match column {
            Column::XbarClock => self.measured_mhz[Clock::Xbar.index()],
            Column::SysClock => self.measured_mhz[Clock::Sys.index()],
            Column::Temp => self.temp_c,
            Column::Watts => self.watts,
            Column::Core => self.core_mhz,
            Column::Mem => self.mem_mhz,
            Column::Video => self.video_mhz,
            Column::XbarSpeed | Column::SysSpeed | Column::VideoSpeed | Column::CoreSpeed => None,
        }
    }
}

/// What is kept of every reading, for the chart.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Column {
    Temp,
    Watts,
    Core,
    Mem,
    Video,
    XbarSpeed,
    SysSpeed,
    VideoSpeed,
    CoreSpeed,
    XbarClock,
    SysClock,
}

impl Column {
    pub const ALL: [Column; 11] = [Column::Temp, Column::Watts, Column::Core, Column::Mem, Column::Video, Column::XbarSpeed, Column::SysSpeed, Column::VideoSpeed, Column::CoreSpeed, Column::XbarClock, Column::SysClock];

    /// The name in the samples of a run file.
    pub fn key(self) -> &'static str {
        match self {
            Column::Temp => "temp",
            Column::Watts => "watts",
            Column::Core => "core",
            Column::Mem => "mem",
            Column::Video => "video",
            Column::XbarSpeed => "xbar_gbs",
            Column::SysSpeed => "sys_gbs",
            Column::VideoSpeed => "video_fps",
            Column::CoreSpeed => "core_fps",
            Column::XbarClock => Clock::Xbar.sample_key(),
            Column::SysClock => Clock::Sys.sample_key(),
        }
    }

    /// The clock that this load tests.
    pub fn clock_of(load: Load) -> Column {
        match load {
            Load::Xbar => Column::XbarClock,
            Load::Sys => Column::SysClock,
            Load::Video => Column::Video,
            Load::Core => Column::Core,
        }
    }
}

/// Every reading of the run, column by column. A value that a reading didn't have is NaN. The measured clocks
/// are here as they are shown: each the mean of the last second's measurements (`Reading::measured_mhz`).
#[derive(Clone, Default, Debug)]
pub struct Series {
    /// Seconds since the run's start.
    pub t: Vec<f64>,
    columns: [Vec<f32>; Column::ALL.len()],
}

impl Series {
    pub fn column(&self, column: Column) -> &[f32] {
        &self.columns[column as usize]
    }

    pub fn len(&self) -> usize {
        self.t.len()
    }

    pub fn is_empty(&self) -> bool {
        self.t.is_empty()
    }
}

/// An error on the run's time line.
#[derive(Clone, PartialEq, Debug)]
pub struct Mark {
    /// Seconds since the run's start.
    pub t: f64,
    pub load: Load,
    pub kind: ErrorKind,
}

#[derive(Default)]
pub struct Run {
    /// Where the run file is.
    pub path: Option<PathBuf>,
    /// The folder the run couldn't be saved in, if it isn't being saved.
    pub not_saved: Option<String>,
    /// The test's name, as on the command line.
    pub test: String,
    pub gpu: String,
    pub driver: String,
    /// When it started, in local time: "2026-01-31 12:34:56".
    pub started: String,
    /// Why there are no sensor readings, if there are none: what the sensors' library said.
    pub no_sensors: Option<String>,
    /// Which of the XBAR and SYS clocks are measured in this run: those that could be read when it started. The run
    /// file says why another couldn't.
    pub clocks: Vec<Clock>,
    /// The variables that were set for the run, each with its value (`crate::variables`).
    pub variables: Vec<(String, String)>,
    /// What was set for the run and did nothing: a sentence for each `STRESS_…` name that the program doesn't have,
    /// such as a misspelt one, and for each variable whose value isn't understood.
    pub not_variables: Vec<String>,
    /// The loads of the test, in its order.
    pub loads: Vec<LoadRow>,
    /// Seconds since the run's start at the latest line.
    pub t: f64,
    /// When every load of the test was ready, which is when the test's time starts to count.
    pub test_began: Option<f64>,
    /// When the test stopped.
    pub test_ended: Option<f64>,
    /// The latest reading.
    pub reading: Option<Reading>,
    pub series: Series,
    /// Every error, in the order seen.
    pub marks: Vec<Mark>,
    /// The part of its work the Core load is in.
    pub segment: Option<String>,
    /// The highest of each reading during the run. Its `limit` and `pstate` mean nothing. The XBAR and SYS clocks
    /// count from a second after the test began, since they can be higher on an idle card and each value is the
    /// mean of a second.
    pub highest: Reading,
    /// The error that ended the test. It is known a little before the run's end, while the loads are stopped
    /// and Windows' log is read.
    pub error: Option<Outcome>,
    /// For how many seconds at most the engine is waiting for Windows to log the driver's side of an error.
    pub waiting_for_log: Option<f64>,
    /// What Windows logged about the graphics driver during the run.
    pub windows_events: Vec<DriverEvent>,
    /// How the run ended. None while it is running.
    pub outcome: Option<Outcome>,
    /// The run file has its end. Without one the run was cut off.
    pub finished: bool,

    /// A line with a time and a type was read, which every line of a run file has.
    any_line: bool,
    /// When the run file says the test started. The loads are not ready yet then.
    test_start: Option<f64>,
    /// The Video load's references are being recorded, or were and the loads are getting ready.
    preparing: bool,
    last_sample: Option<f64>,
    /// What was measured of each clock in the last second, by `Clock::index`.
    measured: [LastSecond; Clock::ALL.len()],
}

/// A run file above this many bytes isn't read. A run of three weeks has about as many.
const LARGEST_FILE: u64 = 1 << 30;
/// A longer line of a run file is passed over. The engine writes lines of about a thousand bytes at most. As JSON a
/// line can take many times its length in memory.
const LONGEST_LINE: usize = 1 << 20;
/// A longer text in a line is cut, in characters. Drawing a very long one takes the window seconds. The engine's have
/// a few hundred.
const LONGEST_TEXT: usize = 1000;
/// How many variables a run is taken to have at most.
const MOST_VARIABLES: usize = 100;
/// A sample with more fields than this is read as JSON. The engine writes about fifteen.
const MOST_FIELDS: usize = 64;

/// A text from a run file.
fn cut(text: &str) -> String {
    text.chars().take(LONGEST_TEXT).collect()
}

/// A text from a run file that a terminal shows, with a space for every character that would do something to it.
fn plain(text: &str) -> String {
    cut(text).replace(char::is_control, " ")
}

/// A line's time, if it is less than three years. A longer one is from a damaged file or from another program's.
fn in_a_run(t: f64) -> Option<f64> {
    Some(t).filter(|t| (0.0..1e8).contains(t))
}

/// The numbers of a `sample` line, each with its name, if the line has only names and numbers, as the engine
/// writes it. This is much faster than parsing JSON. None for every other line, which is then read as JSON.
fn numbers_of_a_sample(line: &str) -> Option<Vec<(&str, f64)>> {
    let fields = line.trim_end().strip_prefix('{')?.strip_suffix('}')?;
    let mut numbers = Vec::with_capacity(16);
    let mut is_a_sample = false;
    for field in fields.split(',') {
        let (name, value) = field.strip_prefix('"')?.split_once("\":")?;
        // Each name is compared with all those before it.
        if numbers.len() == MOST_FIELDS {
            return None;
        }
        if name == "type" {
            // The second field, after the time, so other lines are recognised early.
            if value != "\"sample\"" {
                return None;
            }
            is_a_sample = true;
        } else if value != "null" {
            // Rust reads "inf", "nan", "+1" and ".5" as numbers too. JSON doesn't.
            if !value.starts_with(|c: char| c.is_ascii_digit() || c == '-') || !value.ends_with(|c: char| c.is_ascii_digit()) || name.contains('\\') || numbers.iter().any(|(known, _)| *known == name) {
                return None;
            }
            numbers.push((name, value.parse().ok()?));
        }
    }
    is_a_sample.then_some(numbers)
}

/// The higher of two readings, of which either may be missing.
fn higher(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    a.into_iter().chain(b).reduce(f64::max)
}

impl Run {
    /// Reads a saved run. One without an end didn't finish. A file with text but no line of a run file is an
    /// error. An empty file, or one of zeros, is what a PC crash can leave of a run file.
    pub fn from_file(path: &Path) -> std::io::Result<Run> {
        if std::fs::metadata(path)?.len() > LARGEST_FILE {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "it is larger than 1 GB"));
        }
        // Invalid text damages only its own line.
        let text = String::from_utf8(std::fs::read(path)?).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
        // Some editors put a mark before a text that they save again.
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let mut run = Run::default();
        text.lines().filter(|line| line.len() <= LONGEST_LINE).for_each(|line| run.take_line(line));
        // Only a running engine says where its run file is and whether the run is saved (`run_file`, `not_saved`).
        // Such a line in a file says nothing about that file: the run is the file that was read, and it is saved.
        (run.path, run.not_saved) = (Some(path.to_path_buf()), None);
        if !run.any_line && text.chars().any(|c| c != '\0' && !c.is_whitespace()) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "it isn't a run file"));
        }
        run.closed();
        Ok(run)
    }

    /// Takes one line of a run file. Anything else is ignored.
    pub fn take_line(&mut self, line: &str) {
        // Nearly all of a run file is samples.
        if let Some(numbers) = numbers_of_a_sample(line) {
            let number = |field: &str| numbers.iter().find(|(name, _)| *name == field).map(|(_, number)| *number);
            if let Some(t) = number("t") {
                self.any_line = true;
                self.t = self.t.max(in_a_run(t).unwrap_or(0.0));
                self.take_sample(number, self.t);
                return;
            }
        }
        if let Ok(line) = serde_json::from_str::<Value>(line) {
            self.take(&line);
        }
    }

    /// No more lines will come. A run without an end didn't finish: the PC crashed or restarted, or the engine was
    /// ended from outside. Errors found until then are still its result.
    pub fn closed(&mut self) {
        if self.outcome.is_some() {
            return;
        }
        let counted = self.counted(|row| row.errors);
        self.end_with(if let Some(error) = self.error.clone() {
            error
        } else if !counted.is_empty() {
            Outcome::Counted { loads: counted, left_out: self.left_out(), finished: false }
        } else {
            Outcome::Unfinished { test_secs: self.test_start.map(|start| (self.t - start).max(0.0)) }
        });
    }

    /// The loads as a result lists them.
    pub fn load_times(&self) -> Vec<LoadTime> {
        self.loads.iter().map(|row| LoadTime { load: row.load, tested_secs: row.tested_secs, left_out: if let LoadState::LeftOut(reason) = row.state { Some(reason) } else { None } }).collect()
    }

    /// The loads that reported wrong data, by the number of times that `times` gives for each.
    fn counted(&self, times: impl Fn(&LoadRow) -> u32) -> Vec<Counted> {
        self.loads.iter().map(|row| Counted { load: row.load, times: times(row), tested_secs: row.tested_secs }).filter(|counted| counted.times > 0).collect()
    }

    fn left_out(&self) -> Vec<LoadTime> {
        self.load_times().into_iter().filter(|load| load.left_out.is_some()).collect()
    }

    pub fn ended(&self) -> bool {
        self.outcome.is_some()
    }

    /// A run of this test before its first line: its loads, waiting. The window shows it for a test that hasn't
    /// been started, and until the engine's first line comes. It has the variables that are set for this program,
    /// since the engine inherits them, and what is set and does nothing, as the engine will say it.
    pub fn of(test: &Test) -> Run {
        let variables = crate::variables::set_for_a_run().into_iter().map(|(name, value)| (name.to_string(), value)).collect();
        let mut run = Run { test: test.name.to_string(), variables, ..Run::default() };
        for &load in &test.loads {
            run.row(load);
        }
        for name in crate::variables::not_known() {
            run.not_a_variable(not_a_variable(&plain(&name)));
        }
        for (name, value) in crate::variables::not_understood() {
            run.not_a_variable(not_a_value(name, &cut(&value)));
        }
        run
    }

    /// Keeps a sentence about something that was set and does nothing, once.
    fn not_a_variable(&mut self, sentence: String) {
        if self.not_variables.len() < MOST_VARIABLES && !self.not_variables.contains(&sentence) {
            self.not_variables.push(sentence);
        }
    }

    /// The same run with these clocks. The window uses it until the engine's first line says which are measured.
    pub fn measuring(self, clocks: &[Clock]) -> Run {
        Run { clocks: clocks.to_vec(), ..self }
    }

    /// "Modified test: ..." with the names of the variables that were set for the run. None without any.
    pub fn modified(&self) -> Option<String> {
        crate::text::modified_test(&self.variables.iter().map(|(name, _)| name).collect::<Vec<_>>())
    }

    /// Seconds the test has run: the longest time of its loads, so that it matches the times shown beside it. None
    /// before every load was ready.
    pub fn test_secs(&self) -> Option<f64> {
        self.test_began?;
        Some(self.loads.iter().map(|row| row.tested_secs).fold(0.0, f64::max))
    }

    /// What the run is doing, in a few words. Empty once it has ended.
    pub fn status(&self) -> String {
        if self.ended() {
            String::new()
        } else if self.waiting_for_log.is_some() {
            CHECKING_THE_LOG.to_string()
        } else if self.error.is_some() || self.test_ended.is_some() {
            STOPPING.to_string()
        } else if self.test_began.is_some() {
            let running: Vec<Load> = self.loads.iter().filter(|row| !matches!(row.state, LoadState::LeftOut(_))).map(|row| row.load).collect();
            format!("Running {}", crate::text::names(&running))
        } else if self.preparing {
            PREPARING.to_string()
        } else {
            // Also while the loads get ready, which a load says of itself too.
            "Starting ...".to_string()
        }
    }

    pub fn take(&mut self, line: &Value) {
        let text = |field: &str| cut(line[field].as_str().unwrap_or(""));
        // A path has all its parts.
        let whole = |field: &str| line[field].as_str().unwrap_or("").to_string();
        if let Some(t) = line["t"].as_f64().and_then(in_a_run) {
            self.t = self.t.max(t);
        }
        self.any_line |= line["type"].is_string() && line["t"].is_number();
        let t = self.t;
        // The Video load's references are recorded by a separate process, which run files call video-ref.
        let load_key = line["load"].as_str().unwrap_or("");
        let reference = load_key == "video-ref";
        let load = if reference { Some(Load::Video) } else { Load::from_key(load_key) };
        match line["type"].as_str().unwrap_or("") {
            "run_file" => self.path = Some(PathBuf::from(whole("path"))),
            "not_saved" => self.not_saved = Some(whole("folder")),
            "run_start" => {
                (self.test, self.gpu, self.driver, self.started) = (plain(&text("test")), text("gpu"), text("driver"), plain(&text("started")));
                for key in line["loads"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    if let Some(load) = Load::from_key(key) {
                        self.row(load);
                    }
                }
                // The clocks that the engine can measure.
                if let Some(clocks) = line["clocks"].as_array() {
                    self.clocks = clocks.iter().filter_map(Value::as_str).filter_map(Clock::from_key).collect();
                }
                if let Some(variables) = line["variables"].as_object() {
                    self.variables = variables.iter().take(MOST_VARIABLES).map(|(name, value)| (plain(name), cut(value.as_str().unwrap_or_default()))).collect();
                }
            }
            "no_sensors" => self.no_sensors = Some(text("why")),
            "unknown_variable" => self.not_a_variable(not_a_variable(&plain(&text("name")))),
            "variable_not_understood" => self.not_a_variable(not_a_value(&plain(&text("name")), &text("value"))),
            "load_start" => {
                let Some(load) = load else { return };
                self.preparing |= reference;
                let row = self.row(load);
                if !matches!(row.state, LoadState::LeftOut(_)) {
                    row.state = if reference { LoadState::Preparing } else { LoadState::Starting };
                }
            }
            "load_ready" => {
                let Some(load) = load.filter(|_| !reference) else { return };
                let row = self.row(load);
                row.info = text("info");
                if !matches!(row.state, LoadState::LeftOut(_)) {
                    row.state = LoadState::Running;
                }
            }
            "load_end" | "load_killed" => {
                let Some(load) = load else { return };
                let row = self.row(load);
                if matches!(row.state, LoadState::Preparing | LoadState::Starting | LoadState::Running) {
                    row.state = if reference { LoadState::Waiting } else { LoadState::Stopped };
                    row.speed = None;
                }
            }
            "load_stuck" => {
                if let Some(load) = load {
                    self.row(load).restarts += 1;
                }
            }
            "load_left_out" => {
                let Some(load) = load else { return };
                let row = self.row(load);
                if !matches!(row.state, LoadState::LeftOut(_)) {
                    row.state = LoadState::LeftOut(Reason::from_key(&text("reason")));
                    row.speed = None;
                }
            }
            "test_start" => self.test_start = Some(t),
            "sample" => self.take_sample(|field| line[field].as_f64(), t),
            // The engine was held up until now, and didn't count that time.
            "held_up" => self.last_sample = Some(t),
            "segment" => self.segment = Some(text("kind")),
            kind @ ("counted" | "error") => {
                let Some(load) = load else { return };
                let row = self.row(load);
                row.errors += 1;
                row.counted += u32::from(kind == "counted");
                self.marks.push(Mark { t, load, kind: ErrorKind::WrongData });
            }
            "test_error" => {
                // One error ends a test, so a second such line isn't the engine's.
                let (Some(load), Some(kind), None) = (load, ErrorKind::from_key(&text("kind")), &self.error) else { return };
                let counted = self.counted(|row| row.counted);
                self.see_error(Outcome::Error { load, kind, detail: text("detail"), during: text("during"), after_secs: line["after_secs"].as_f64().unwrap_or(0.0), counted }, t);
            }
            "waiting_for_log" => self.waiting_for_log = Some(line["secs"].as_f64().unwrap_or(0.0)),
            "windows_event" => self.windows_events.push(DriverEvent { source: text("source"), id: line["id"].as_u64().unwrap_or(0) as u32, time: text("time"), text: text("text") }),
            "test_end" => self.test_ended = self.test_ended.or(Some(t)),
            "run_end" => self.take_end(line, t),
            _ => {}
        }
        if self.test_began.is_none() && self.test_start.is_some() {
            // The test's time counts from when every load that can run is ready.
            let waiting = self.loads.iter().any(|row| !matches!(row.state, LoadState::Running | LoadState::LeftOut(_)));
            if !waiting && self.loads.iter().any(|row| row.state == LoadState::Running) {
                self.test_began = Some(t);
                self.preparing = false;
            }
        }
    }

    fn take_sample(&mut self, number: impl Fn(&str) -> Option<f64>, t: f64) {
        let whole = |field: &str| number(field).filter(|x| *x >= 0.0 && x.fract() == 0.0).map(|x| x as u64);
        // No clock in MHz, power, temperature or speed is this high. Such a number is from a damaged file, or was put
        // into it by hand.
        let number = |field: &str| number(field).filter(|x| x.abs() < 1e6);
        let measured = Clock::ALL.map(|clock| number(clock.sample_key()).map(|mhz| self.measured[clock.index()].take(t, mhz)));
        let reading = Reading {
            temp_c: number("temp"),
            watts: number("watts"),
            core_mhz: number("core"),
            mem_mhz: number("mem"),
            video_mhz: number("video"),
            limit: whole("limit"),
            pstate: whole("pstate").map(|p| p as u32),
            measured_mhz: measured,
        };
        // From a second into the test, the value shown for a measured clock comes from the test alone.
        if self.test_ended.is_none() && self.test_began.is_some_and(|began| t - AVERAGED_OVER >= began) {
            for (highest, mhz) in self.highest.measured_mhz.iter_mut().zip(measured) {
                *highest = higher(*highest, mhz);
            }
        }
        let highest = &mut self.highest;
        (highest.temp_c, highest.watts) = (higher(highest.temp_c, reading.temp_c), higher(highest.watts, reading.watts));
        (highest.core_mhz, highest.mem_mhz, highest.video_mhz) = (higher(highest.core_mhz, reading.core_mhz), higher(highest.mem_mhz, reading.mem_mhz), higher(highest.video_mhz, reading.video_mhz));
        self.reading = Some(reading);
        self.series.t.push(t);
        for column in Column::ALL {
            let value = match column {
                Column::XbarClock | Column::SysClock => reading.of(column),
                _ => number(column.key()),
            };
            self.series.columns[column as usize].push(value.map_or(f32::NAN, |x| x as f32));
        }
        // Counted as the engine does: a load's time grows while the test runs and the load is ready. It is counted
        // from the last reading, or from the start of the test if that came later.
        let counting = self.test_began.is_some() && self.test_ended.is_none();
        let dt = self.test_began.map_or(0.0, |began| t - self.last_sample.map_or(began, |last| last.max(began)));
        self.last_sample = Some(t);
        for row in &mut self.loads {
            if row.state == LoadState::Running {
                row.speed = number(&row.load.speed_key()).or(row.speed);
                if counting {
                    row.tested_secs += dt;
                }
            }
        }
    }

    fn take_end(&mut self, line: &Value, t: f64) {
        let text = |field: &str| cut(line[field].as_str().unwrap_or(""));
        // The end has the engine's count of each load's time, in whole seconds. Without it, what was counted here
        // stands.
        for row in &mut self.loads {
            if let Some(secs) = line["tested_secs"][row.load.key()].as_f64() {
                row.tested_secs = secs;
            }
        }
        let counted_by_the_end = |row: &LoadRow| line["counted"][row.load.key()].as_u64().map_or(0, |times| u32::try_from(times).unwrap_or(u32::MAX));
        let outcome = match text("result").as_str() {
            "error" => {
                let (Some(load), Some(kind)) = (Load::from_key(&text("load")), ErrorKind::from_key(&text("kind"))) else {
                    self.finished = true;
                    return self.end_with(Outcome::Other(text("result")));
                };
                // The `test_error` line, which comes before this one, has the detail. What was counted until then
                // is known since that line. The count in this one also has what was found while the loads stopped.
                let (detail, counted) = match &self.error {
                    Some(Outcome::Error { detail, counted, .. }) => (detail.clone(), counted.clone()),
                    _ => (String::new(), self.counted(counted_by_the_end)),
                };
                let during = Some(text("during")).filter(|during| !during.is_empty()).unwrap_or(THE_TEST.to_string());
                let error = Outcome::Error { load, kind, detail, during, after_secs: line["after_secs"].as_f64().unwrap_or(0.0), counted };
                if line["tested_secs"].is_object() {
                    self.have_the_time_of(&error, f64::round);
                }
                if self.error.is_none() {
                    self.see_error(error.clone(), t);
                }
                self.with_times(error)
            }
            "errors_counted" => {
                let loads = self.counted(counted_by_the_end);
                // Counted in loads that this version doesn't have.
                if loads.is_empty() { Outcome::Other(text("result")) } else { Outcome::Counted { loads, left_out: self.left_out(), finished: true } }
            }
            // The result is that of every load, so it isn't known if one of them isn't known here.
            result @ ("no_errors" | "nothing_ran") if line["tested_secs"].as_object().is_some_and(|tested| tested.keys().any(|load| Load::from_key(load).is_none())) => Outcome::Other(result.to_string()),
            "no_errors" | "nothing_ran" => Outcome::NoErrors(self.load_times()),
            other => Outcome::Other(other.to_string()),
        };
        self.finished = true;
        self.end_with(outcome);
    }

    /// The error that ended the test is known. The run's end follows a little later.
    fn see_error(&mut self, error: Outcome, t: f64) {
        self.have_the_time_of(&error, |after_secs| after_secs);
        if let Outcome::Error { load, kind, .. } = &error {
            let row = self.row(*load);
            (row.state, row.speed) = (LoadState::Error, None);
            // Wrong data already has a mark, from the load's own line.
            if *kind != ErrorKind::WrongData || !self.marks.iter().any(|mark| mark.load == *load) {
                self.marks.push(Mark { t: self.test_ended.unwrap_or(t), load: *load, kind: *kind });
            }
        }
        self.test_ended = self.test_ended.or(Some(t));
        self.error = Some(self.with_times(error));
    }

    /// The loads that ran until this error have at least its time, as `written`. The engine gives the time of an error
    /// to a tenth of a second, and the loads were last counted at the reading before it.
    fn have_the_time_of(&mut self, error: &Outcome, written: fn(f64) -> f64) {
        let Outcome::Error { during, after_secs, .. } = error else { return };
        for row in self.loads.iter_mut().filter(|_| during == THE_TEST) {
            if matches!(row.state, LoadState::Running | LoadState::Stopped | LoadState::Error) && row.tested_secs < *after_secs && after_secs - row.tested_secs <= 1.0 {
                row.tested_secs = row.tested_secs.max(written(*after_secs));
            }
        }
    }

    /// An error whose counted wrong data has the times that the loads have now.
    fn with_times(&self, mut error: Outcome) -> Outcome {
        if let Outcome::Error { counted, .. } = &mut error {
            for counted in counted {
                counted.tested_secs = self.loads.iter().find(|row| row.load == counted.load).map_or(counted.tested_secs, |row| row.tested_secs);
            }
        }
        error
    }

    fn end_with(&mut self, outcome: Outcome) {
        self.test_ended = self.test_ended.or(Some(self.t));
        self.waiting_for_log = None;
        self.preparing = false;
        for row in &mut self.loads {
            if !matches!(row.state, LoadState::LeftOut(_) | LoadState::Error) {
                row.state = LoadState::Stopped;
            }
            row.speed = None;
        }
        self.outcome = Some(outcome);
    }

    /// The row of a load. One that the start of the file doesn't list gets its row when it is first named.
    fn row(&mut self, load: Load) -> &mut LoadRow {
        let at = self.loads.iter().position(|row| row.load == load).unwrap_or_else(|| {
            self.loads.push(LoadRow { load, state: LoadState::Waiting, info: String::new(), speed: None, tested_secs: 0.0, errors: 0, counted: 0, restarts: 0 });
            self.loads.len() - 1
        });
        &mut self.loads[at]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Samples have a fast reader of their own. What it can't read is read as JSON.
    #[test]
    fn a_sample_is_the_same_read_either_way() {
        let begun = || {
            let mut run = Run::default();
            for line in [
                r#"{"t": 0.0, "type": "run_start", "test": "sys", "loads": ["sys"], "clocks": ["xbar", "sys"]}"#,
                r#"{"t": 0.0, "type": "test_start", "loads": ["sys"]}"#,
                r#"{"t": 1.0, "type": "load_ready", "load": "sys", "info": ""}"#,
            ] {
                run.take_line(line);
            }
            run
        };
        let all_of = |run: &Run| format!("{:?} {:?} {:?} {:?} {:?} {} {}", run.t, run.reading, run.highest, run.series, run.loads, run.any_line, run.test_began.is_some());
        let line = r#"{"t":2.53,"type":"sample","temp":40,"watts":60.5,"core":2000,"mem":14000,"video":null,"limit":4,"pstate":1,"sys_gbs":151.25,"xbar_mhz":2100.0,"sys_mhz":2.2005e3}"#;
        assert!(numbers_of_a_sample(line).is_some_and(|numbers| numbers.len() == 10));
        let (mut quick, mut as_json) = (begun(), begun());
        quick.take_line(line);
        as_json.take(&serde_json::from_str(line).unwrap());
        assert_eq!(all_of(&quick), all_of(&as_json));
        assert_eq!((quick.series.len(), quick.loads[0].speed), (1, Some(151.25)));

        // Valid JSON, but not as the engine writes it: another order, spaces, a text, a name twice.
        for line in [r#"{"t": 2.5, "type": "sample", "core": 3000}"#, r#"{"t":2.5,"type":"sample","core":3000,"why":"a, b"}"#, r#"{"t":2.5,"type":"sample","core":1,"core":3000}"#] {
            assert!(numbers_of_a_sample(line).is_none(), "{line}");
            let mut run = begun();
            run.take_line(line);
            assert_eq!(run.reading.and_then(|reading| reading.core_mhz), Some(3000.0), "{line}");
        }
        // Not JSON, or another kind of line.
        for line in [r#"{"t":2.5,"type":"sample","core":+3000}"#, r#"{"t":2.5,"type":"sample","core":inf}"#, r#"{"t":2.5,"type":"sample","core":30"#, r#"{"t":2.5,"type":"test_end"}"#, "{}", ""] {
            assert!(numbers_of_a_sample(line).is_none(), "{line}");
            let mut run = begun();
            run.take_line(line);
            assert!(run.reading.is_none() && run.series.is_empty(), "{line}");
        }
    }

    #[test]
    fn a_number_that_no_reading_can_be_is_passed_over() {
        for (value, taken) in [("1e400", None), ("-1e400", None), ("1e39", None), ("3000", Some(3000.0))] {
            // As the engine writes a sample, and in a form that is read as JSON. JSON has no number like 1e400, so
            // that whole line is damaged.
            for line in [format!("{{\"t\":2.0,\"type\":\"sample\",\"core\":{value},\"xbar_mhz\":{value},\"sys_gbs\":{value}}}"), format!("{{\"t\": 2.0, \"type\": \"sample\", \"core\": {value}, \"xbar_mhz\": {value}, \"sys_gbs\": {value}}}")] {
                let mut run = run_of(&[
                    json!({"t": 0.0, "type": "run_start", "test": "sys", "loads": ["sys"], "clocks": ["xbar", "sys"]}),
                    json!({"t": 0.0, "type": "load_ready", "load": "sys", "info": ""}),
                ]);
                run.take_line(&line);
                assert_eq!((run.highest.core_mhz, run.reading.and_then(|reading| reading.of(Column::XbarClock)), run.loads[0].speed), (taken, taken, taken), "{line}");
                assert!(run.series.columns.iter().flatten().all(|number| !number.is_infinite()), "{line}");
            }
        }
    }

    #[test]
    fn a_test_that_was_not_started_has_its_loads_and_nothing_else() {
        let mut run = Run::of(&Test::combined());
        assert_eq!(run.loads.iter().map(|row| (row.load, row.state.clone())).collect::<Vec<_>>(), [(Load::Xbar, LoadState::Waiting), (Load::Sys, LoadState::Waiting), (Load::Video, LoadState::Waiting)]);
        assert!(!run.ended() && run.reading.is_none() && run.test_began.is_none() && run.series.is_empty() && run.path.is_none());
        assert_eq!((run.test.as_str(), run.test_secs()), ("combined", None));
        // The engine's first line names the same loads, so the rows stay as they are.
        run.take(&json!({"t": 0.0, "type": "run_start", "test": "combined", "gpu": "A card", "driver": "1.0", "started": "2026-12-20 10:00:00", "loads": ["xbar", "sys", "video"]}));
        assert_eq!((run.loads.len(), run.gpu.as_str(), run.status().as_str()), (3, "A card", "Starting ..."));
    }

    fn run_of(lines: &[Value]) -> Run {
        let mut run = Run::default();
        lines.iter().for_each(|line| run.take(line));
        run
    }

    #[test]
    fn a_load_time_counts_from_when_every_load_is_ready() {
        let mut run = run_of(&[
            json!({"t": 0.0, "type": "run_start", "test": "combined", "loads": ["xbar", "sys"]}),
            json!({"t": 0.0, "type": "test_start", "loads": ["xbar", "sys"]}),
            json!({"t": 0.1, "type": "load_start", "load": "xbar"}),
            json!({"t": 0.1, "type": "load_start", "load": "sys"}),
            json!({"t": 1.0, "type": "load_ready", "load": "xbar", "info": "ready"}),
            json!({"t": 1.5, "type": "sample", "temp": 40, "core": 3000, "xbar_gbs": 4000.0}),
        ]);
        assert_eq!((run.test_began, run.loads[0].tested_secs, run.status().as_str()), (None, 0.0, "Starting ..."));
        run.take(&json!({"t": 2.0, "type": "load_ready", "load": "sys", "info": "ready"}));
        assert_eq!(run.status(), "Running XBAR + SYS");
        run.take(&json!({"t": 2.5, "type": "sample", "temp": 41, "core": 3100, "xbar_gbs": 4000.0, "sys_gbs": 150.0}));
        run.take(&json!({"t": 3.5, "type": "sample", "temp": 42, "core": 3050, "xbar_gbs": 4010.0, "sys_gbs": 151.0}));
        assert_eq!(run.test_began, Some(2.0));
        assert_eq!((run.loads[0].tested_secs, run.loads[1].tested_secs), (1.5, 1.5));
        assert_eq!((run.loads[0].speed, run.loads[1].speed, run.highest.core_mhz, run.highest.temp_c), (Some(4010.0), Some(151.0), Some(3100.0), Some(42.0)));
        assert_eq!(run.series.len(), 3);
        assert!(run.series.column(Column::SysSpeed)[0].is_nan() && run.series.column(Column::SysSpeed)[2] == 151.0);
        assert_eq!(run.test_secs(), Some(1.5));
    }

    #[test]
    fn a_run_is_being_prepared_from_the_first_reference_until_every_load_is_ready() {
        let mut run = run_of(&[json!({"t": 0.0, "type": "run_start", "test": "video", "loads": ["video"]})]);
        let mut said = vec![run.status()];
        for line in [
            json!({"t": 0.1, "type": "load_start", "load": "video-ref"}),
            json!({"t": 2.0, "type": "load_end", "load": "video-ref", "exit": "exit code: 0"}),
            json!({"t": 2.0, "type": "test_start", "loads": ["video"]}),
            json!({"t": 2.1, "type": "load_start", "load": "video"}),
            json!({"t": 2.4, "type": "load_ready", "load": "video", "info": ""}),
        ] {
            run.take(&line);
            said.push(run.status());
        }
        assert_eq!(said, ["Starting ...", PREPARING, PREPARING, PREPARING, PREPARING, "Running Video"]);
        assert_eq!(run.test_began, Some(2.4));
    }

    #[test]
    fn a_time_that_the_engine_was_held_up_for_is_not_time_tested() {
        let mut run = run_of(&[
            json!({"t": 0.0, "type": "run_start", "test": "xbar", "loads": ["xbar"]}),
            json!({"t": 0.0, "type": "test_start", "loads": ["xbar"]}),
            json!({"t": 1.0, "type": "load_ready", "load": "xbar", "info": ""}),
            json!({"t": 2.0, "type": "sample", "temp": 40, "xbar_gbs": 4000.0}),
            json!({"t": 32.0, "type": "held_up", "secs": 30.0}),
        ]);
        run.take(&json!({"t": 33.0, "type": "sample", "temp": 40, "xbar_gbs": 4000.0}));
        assert_eq!(run.test_secs(), Some(2.0));
    }

    #[test]
    fn a_measured_clock_is_the_mean_of_a_second_and_its_highest_is_of_the_test() {
        let sample = |t: f64, xbar: f64| json!({"t": t, "type": "sample", "temp": 40, "xbar_mhz": xbar});
        let shown = |run: &Run| run.reading.unwrap().of(Column::XbarClock);
        let mut run = run_of(&[
            json!({"t": 0.0, "type": "run_start", "test": "xbar", "loads": ["xbar"], "clocks": ["xbar"]}),
            json!({"t": 0.0, "type": "test_start", "loads": ["xbar"]}),
            // The card is idle. Its clock can be higher then than under load.
            sample(0.5, 1420.0),
            sample(0.75, 2740.0),
            sample(1.0, 2740.0),
            json!({"t": 1.0, "type": "load_ready", "load": "xbar", "info": ""}),
        ]);
        assert_eq!((run.clocks.as_slice(), run.test_began, shown(&run)), (&[Clock::Xbar][..], Some(1.0), Some(2300.0)));
        // In the test's first second the mean still has measurements from before the test, so it isn't counted.
        run.take(&sample(1.25, 2700.0));
        run.take(&sample(1.5, 2720.0));
        assert_eq!((shown(&run), run.highest.of(Column::XbarClock)), (Some(2725.0), None));
        run.take(&sample(1.75, 2700.0));
        run.take(&sample(2.0, 2720.0));
        assert_eq!((shown(&run), run.highest.of(Column::XbarClock)), (Some(2710.0), Some(2710.0)));
        // A reading without the clock.
        run.take(&json!({"t": 2.25, "type": "sample", "temp": 40}));
        assert_eq!((shown(&run), run.highest.of(Column::XbarClock)), (None, Some(2710.0)));
        // After the test the card is idle again, which doesn't count for the highest.
        run.take(&json!({"t": 2.3, "type": "test_end"}));
        run.take(&sample(2.5, 2770.0));
        assert_eq!((shown(&run), run.highest.of(Column::XbarClock)), (Some(2730.0), Some(2710.0)));
        // The chart has the means. The run file has the single measurements.
        let charted = run.series.column(Column::XbarClock);
        assert_eq!((charted[..3].to_vec(), charted[6], charted[8]), (vec![1420.0, 2080.0, 2300.0], 2710.0, 2730.0));
        assert!(charted[7].is_nan() && run.series.column(Column::SysClock).iter().all(|mhz| mhz.is_nan()));
        assert_eq!((run.reading.unwrap().of(Column::SysClock), run.highest.of(Column::SysClock)), (None, None));
        // A file that names no clocks has none.
        assert!(run_of(&[json!({"t": 0.0, "type": "run_start", "test": "xbar", "loads": ["xbar"]})]).clocks.is_empty());
        assert_eq!(Run::of(&Test::xbar()).measuring(&Clock::ALL).clocks, Clock::ALL);
    }

    #[test]
    fn a_load_that_is_left_out_does_not_hold_the_test_up() {
        let run = run_of(&[
            json!({"t": 0.0, "type": "run_start", "test": "combined", "loads": ["xbar", "sys"]}),
            json!({"t": 0.0, "type": "test_start", "loads": ["xbar", "sys"]}),
            json!({"t": 0.1, "type": "load_start", "load": "sys"}),
            json!({"t": 0.3, "type": "load_fatal", "load": "sys", "kind": "unavailable", "msg": "no card"}),
            json!({"t": 0.3, "type": "load_left_out", "load": "sys", "reason": "no_card", "detail": "Vulkan found no NVIDIA card"}),
            json!({"t": 0.4, "type": "load_end", "load": "sys", "exit": "exit code: 3"}),
            json!({"t": 1.0, "type": "load_ready", "load": "xbar", "info": ""}),
        ]);
        assert_eq!(run.test_began, Some(1.0));
        assert_eq!(run.loads[1].state, LoadState::LeftOut(Reason::NoCard));
        assert_eq!(run.status(), "Running XBAR");
    }

    #[test]
    fn an_error_is_known_before_the_run_ends() {
        let mut run = run_of(&[
            json!({"t": 0.0, "type": "run_start", "test": "sys", "loads": ["sys"]}),
            json!({"t": 0.0, "type": "test_start", "loads": ["sys"]}),
            json!({"t": 1.0, "type": "load_ready", "load": "sys", "info": ""}),
            json!({"t": 1.2, "type": "sample", "temp": 40}),
            json!({"t": 8.9, "type": "sample", "temp": 40}),
            json!({"t": 9.0, "type": "load_fatal", "load": "sys", "kind": "driver_error", "msg": "ERROR_DEVICE_LOST"}),
            json!({"t": 9.0, "type": "test_error", "load": "sys", "kind": "driver_error", "during": "the test", "after_secs": 8.0, "detail": "ERROR_DEVICE_LOST"}),
            json!({"t": 9.1, "type": "waiting_for_log", "secs": 25.0}),
        ]);
        assert!(!run.ended());
        assert_eq!(run.error.as_ref().map(Outcome::text).as_deref(), Some("Error in SYS after 0:08: the driver reported an error."));
        assert_eq!(run.status(), "Checking the Windows event log ...");
        assert_eq!((run.loads[0].state.clone(), run.marks.len(), run.marks[0].t, run.marks[0].kind), (LoadState::Error, 1, 9.0, ErrorKind::DriverError));
        // The times are the engine's 8.0 s, not the 7.9 s counted up to the last reading.
        assert_eq!((run.loads[0].tested_secs, run.test_secs()), (8.0, Some(8.0)));
        run.take(&json!({"t": 20.0, "type": "windows_event", "time": "2026-12-18T10:21:07Z", "source": "nvlddmkm", "id": 153, "text": "reset"}));
        run.take(&json!({"t": 20.1, "type": "run_end", "result": "error", "load": "sys", "kind": "driver_error", "during": "the test", "after_secs": 8.0}));
        assert_eq!(run.outcome, run.error);
        assert_eq!((run.marks.len(), run.windows_events.len(), run.status().as_str()), (1, 1, ""));
    }

    #[test]
    fn after_an_error_the_loads_have_the_time_that_the_error_has() {
        // The run's end has the times in whole seconds, as they were counted at the last reading: 59 s for an error
        // after 59.6, which is said to be after 1:00.
        let mut lines = [
            json!({"t": 0.0, "type": "run_start", "test": "combined", "loads": ["xbar", "sys", "video"]}),
            json!({"t": 0.0, "type": "test_start", "loads": ["xbar", "sys", "video"]}),
            json!({"t": 0.0, "type": "load_ready", "load": "xbar", "info": ""}),
            json!({"t": 0.0, "type": "load_ready", "load": "sys", "info": ""}),
            json!({"t": 0.0, "type": "load_ready", "load": "video", "info": ""}),
            json!({"t": 58.0, "type": "sample", "temp": 40}),
            json!({"t": 58.0, "type": "load_left_out", "load": "video", "reason": "out_of_memory"}),
            json!({"t": 59.4, "type": "sample", "temp": 40}),
            json!({"t": 59.6, "type": "test_error", "load": "sys", "kind": "driver_error", "during": "the test", "after_secs": 59.6, "detail": "made up"}),
            json!({"t": 59.9, "type": "run_end", "result": "error", "load": "sys", "kind": "driver_error", "during": "the test", "after_secs": 59.6, "tested_secs": {"xbar": 59.0, "sys": 59.0, "video": 58.0}}),
        ];
        // Also where the line of the error is damaged, and where the file ends after it.
        let times = |run: &Run| run.loads.iter().map(|row| row.tested_secs).collect::<Vec<_>>();
        for run in [run_of(&lines), run_of(&[&lines[..8], &lines[9..]].concat())] {
            assert_eq!(run.outcome.as_ref().unwrap().text(), "Error in SYS after 1:00: the driver reported an error.");
            assert_eq!((run.test_secs(), times(&run)), (Some(60.0), vec![60.0, 60.0, 58.0]));
        }
        assert_eq!(times(&run_of(&lines[..9])), [59.6, 59.6, 58.0]);
        // An end that has the time of the error itself keeps it.
        lines[9]["tested_secs"] = json!({"xbar": 59.6, "sys": 59.6, "video": 58.0});
        assert_eq!(times(&run_of(&lines)), [59.6, 59.6, 58.0]);
    }

    #[test]
    fn an_error_has_what_was_counted_before_it() {
        let start = [
            json!({"t": 0.0, "type": "run_start", "test": "combined", "loads": ["xbar", "sys"], "stop_on_error": false}),
            json!({"t": 0.0, "type": "test_start", "loads": ["xbar", "sys"]}),
            json!({"t": 1.0, "type": "load_ready", "load": "xbar", "info": ""}),
            json!({"t": 1.0, "type": "load_ready", "load": "sys", "info": ""}),
            json!({"t": 40.0, "type": "counted", "load": "sys", "kind": "wrong_data", "what": "2 wrong words"}),
            json!({"t": 50.0, "type": "counted", "load": "sys", "kind": "wrong_data", "what": "1 wrong word"}),
            json!({"t": 60.9, "type": "sample", "temp": 60}),
        ];
        let error = json!({"t": 61.0, "type": "test_error", "load": "xbar", "kind": "driver_error", "during": "the test", "after_secs": 60.0, "detail": "made up"});
        // Found while the loads were being stopped. The result was known by then, and stays as it was.
        let late = json!({"t": 61.5, "type": "counted", "load": "sys", "kind": "wrong_data", "what": "3 wrong words"});
        let end = json!({"t": 62.0, "type": "run_end", "result": "error", "load": "xbar", "kind": "driver_error", "during": "the test", "after_secs": 60.0, "counted": {"sys": 3, "another": 4}, "tested_secs": {"xbar": 60.0, "sys": 60.0}});
        let read = |lines: &[&Value]| {
            let mut run = run_of(&start);
            lines.iter().for_each(|line| run.take(line));
            run
        };
        let says = |times: &str| format!("Error in XBAR after 1:00: the driver reported an error.\nErrors in SYS: wrong data {times} in 1:00.");
        // Known with the error, before the run ends, and the same after its end.
        let mut run = read(&[&error]);
        assert_eq!(run.error.as_ref().map(Outcome::text), Some(says("2 times")));
        run.take(&late);
        run.take(&end);
        assert_eq!((run.outcome.as_ref().map(Outcome::text), run.loads[1].errors), (Some(says("2 times")), 3));
        assert_eq!(run.outcome, run.error);
        // The same for a file that was cut off after the error.
        let mut run = read(&[&error]);
        run.closed();
        assert_eq!((run.outcome.as_ref().map(Outcome::text), run.finished), (Some(says("2 times")), false));
        // Where the line of the error is damaged, the end has the count.
        assert_eq!(read(&[&end]).outcome.as_ref().map(Outcome::text), Some(says("3 times")));

        // A test that stops on error has counted nothing: the wrong data is the error itself, however many loads
        // reported some.
        let found = |load: &str| json!({"t": 60.9, "type": "error", "load": load, "kind": "wrong_data", "what": "2 wrong words"});
        let mut run = run_of(&start[..4]);
        for line in [&found("sys"), &found("xbar"), &json!({"t": 61.0, "type": "test_error", "load": "sys", "kind": "wrong_data", "during": "the test", "after_secs": 60.0, "detail": "made up"})] {
            run.take(line);
        }
        run.closed();
        assert_eq!(run.outcome.unwrap().text(), "Error in SYS after 1:00: wrong data.");
    }

    #[test]
    fn a_long_text_is_cut_and_the_path_of_a_running_engine_is_not() {
        let long = "W".repeat(400_000);
        let variables: serde_json::Map<String, Value> = (0..1000).map(|n| (format!("{n}{long}")[..2000].to_string(), json!(long))).collect();
        let mut run = run_of(&[
            json!({"t": 0.0, "type": "run_start", "test": long, "gpu": long, "driver": long, "started": long, "loads": ["sys"], "variables": variables}),
            json!({"t": 0.0, "type": "no_sensors", "why": long}),
            json!({"t": 1.0, "type": "test_error", "load": "sys", "kind": "wrong_data", "during": long, "after_secs": 1.0, "detail": long}),
        ]);
        let Some(Outcome::Error { detail, during, .. }) = &run.error else { panic!("{:?}", run.error) };
        for text in [&run.test, &run.gpu, &run.driver, &run.started, run.no_sensors.as_ref().unwrap(), detail, during, &run.variables[0].0, &run.variables[0].1] {
            assert_eq!(text.len(), LONGEST_TEXT);
        }
        assert_eq!(run.variables.len(), MOST_VARIABLES);
        let folder = "folder/".repeat(1000);
        run.take(&json!({"type": "run_file", "path": folder}));
        run.take(&json!({"type": "not_saved", "folder": folder}));
        assert_eq!((run.path, run.not_saved), (Some(PathBuf::from(&folder)), Some(folder)));
    }

    #[test]
    fn what_was_set_and_is_no_variable_is_kept_once() {
        let mut run = Run::default();
        run.take(&json!({"t": 0.0, "type": "run_start", "test": "xbar", "loads": ["xbar"]}));
        // A name that is one letter short of a variable's, and a variable with a value that it doesn't take.
        let (misspelt, variable) = (crate::variables::FAKE.name.trim_end_matches('E'), crate::variables::HANG_SECS.name);
        run.take(&json!({"t": 0.0, "type": "unknown_variable", "name": misspelt}));
        run.take(&json!({"t": 0.0, "type": "variable_not_understood", "name": variable, "value": "soon"}));
        // The window knows them before the engine says them.
        run.take(&json!({"t": 0.0, "type": "unknown_variable", "name": misspelt}));
        assert_eq!(run.not_variables, [format!("{misspelt} isn't a variable of this program."), format!("{variable}=soon isn't understood.")]);
        assert_eq!(run.modified(), None);
        for n in 0..2 * MOST_VARIABLES {
            run.take(&json!({"t": 0.0, "type": "unknown_variable", "name": format!("{}{n}", crate::variables::PREFIX)}));
        }
        assert_eq!(run.not_variables.len(), MOST_VARIABLES);
    }

    #[test]
    fn a_run_has_the_variables_that_its_file_names() {
        let start = |variables: Value| {
            let mut line = json!({"t": 0.0, "type": "run_start", "test": "xbar", "loads": ["xbar"]});
            if !variables.is_null() {
                line["variables"] = variables;
            }
            run_of(&[line])
        };
        // Names come from the table. No other source file may have one as text (tests/variables.rs).
        let (fake, clocks) = (crate::variables::FAKE.name, crate::variables::CLOCKS.name);
        let set = [(fake.to_string(), "xbar=error@5".to_string()), (clocks.to_string(), "fake".to_string())];
        let run = start(Value::Object(set.iter().map(|(name, value)| (name.clone(), json!(value))).collect()));
        assert_eq!(run.variables, set);
        assert_eq!(run.modified(), Some(format!("Modified test: {fake}, {clocks}")));
        // None was set, or the file doesn't say.
        assert_eq!((start(json!({})).modified(), start(Value::Null).modified()), (None, None));
    }

    #[test]
    fn a_run_without_an_end_did_not_finish() {
        let lines = [
            json!({"t": 0.0, "type": "run_start", "test": "core", "loads": ["core"]}),
            json!({"t": 30.0, "type": "test_start", "loads": ["core"]}),
            json!({"t": 5030.0, "type": "sample", "temp": 70}),
        ];
        let mut run = run_of(&lines);
        run.closed();
        assert_eq!(run.outcome, Some(Outcome::Unfinished { test_secs: Some(5000.0) }));
        let mut run = run_of(&lines[..1]);
        run.closed();
        assert_eq!(run.outcome.unwrap().text(), "This run didn't finish.");
    }

    #[test]
    fn what_is_not_known_here_is_shown_as_unknown() {
        // A reason, a result and a test of another version. The loads are named only when they start.
        let run = run_of(&[
            json!({"t": 0.0, "type": "run_start", "test": "combined", "loads": ["xbar", "sys"]}),
            json!({"t": 0.3, "type": "load_left_out", "load": "sys", "reason": "another_reason"}),
            json!({"t": 9.0, "type": "run_end", "result": "no_errors", "tested_secs": {"xbar": 8.0, "sys": 0.0}, "left_out": ["sys"]}),
        ]);
        assert_eq!(run.outcome.as_ref().unwrap().text(), "No Errors Found\n  XBAR   0:08\n  SYS    didn't run");
        let run = run_of(&[
            json!({"t": 0.0, "type": "run_start", "test": "another_test"}),
            json!({"t": 0.0, "type": "load_start", "load": "xbar"}),
            json!({"t": 9.0, "type": "run_end", "result": "another_result"}),
        ]);
        assert_eq!((run.test.as_str(), run.loads.len()), ("another_test", 1));
        assert_eq!(run.outcome, Some(Outcome::Other("another_result".to_string())));
    }
}

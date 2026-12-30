//! Runs a test: starts and stops the loads, reads the sensors, writes the run file and reports what was found.
//!
//! - Every load of the test that can run does. One that can't is named with the reason, and the others carry on.
//! - A load that the driver has no memory or no encoder session for is left out. That isn't an error of the card:
//!   other programs may be using it.
//! - The test ends at the first error, or goes on and counts each report of wrong data (`Options::stop_on_error`).
//!   A driver error, or a load that ends or hangs, ends it either way.
//! - A load's last check comes after it was asked to stop, and what that finds counts too. A load that has to be
//!   ended by force has stopped responding, which is an error, unless it was still getting ready.
//! - When the system ends the program, a load gets only a few seconds to stop. That is too short to tell a load that
//!   hangs from one that is busy, so a load that is ended by force then is no error, unless it was silent well
//!   before. The run gets no end in its file, and is one that didn't finish. So does a run whose loads were ended
//!   together with the program, for example by a terminal that is closed: they were cut off before their last check.
//! - A pause of the engine, because the PC slept or a disk or a console held it up, isn't taken for a load's
//!   silence and isn't counted as time tested.
//! - The test's start is on disk before its loads start, and the file is saved to disk once a minute after that.
//!   So after a PC crash the run file says what was running and for about how long. The Core load names each part
//!   of its work before starting it, and waits until that is on disk too.
//! - After an error, what Windows logged about the graphics driver during the run is added, word for word.
//! - The variables that are set for a run (`crate::variables`) are in the run file's first line, and their names are
//!   under the result.
//!
//! It prints either text or, with `--lines`, every line of the run file as it is saved, which is what the GUI reads.
//! Two of those lines are not in the file: `run_file` (where the file is), which comes first, and `not_saved` (the
//! file couldn't be created, or the disk had no room for a line).

use crate::clocks::{Clock, LastSecond};
use crate::nv::nvml::Sample;
use crate::os;
use crate::run::Run;
use crate::variables;
use crate::test::{Load, Test};
use crate::text::{card_and_driver, clock, how_to_stop, names, modified_test, not_a_variable, not_a_value, round1, thousands, Counted, ErrorKind, LoadTime, Outcome, Reason, CHECKING_THE_LOG, NO_SENSORS, PREPARING, THE_TEST, WINDOWS_LOGGED};
use crate::watch::Watch;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How the engine reports what it does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Report {
    /// Text, for a reader.
    Text,
    /// The lines of the run file. Unless the test has a set length (`Options::for_secs`), it stops when the
    /// engine's input closes.
    Lines,
}

/// How a test is run: what the user chose beside the test.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Options {
    pub report: Report,
    /// End the test at the first wrong data. Without it each report of wrong data is counted and the test goes on.
    pub stop_on_error: bool,
    /// Stop the test after this many seconds (`--for`). Such a test doesn't read its input, which may be closed
    /// from the start.
    pub for_secs: Option<f64>,
}

static LINES: AtomicBool = AtomicBool::new(false);

fn lines_mode() -> bool {
    LINES.load(Ordering::Relaxed)
}

/// Prints text. With `--lines` it prints nothing.
macro_rules! say {
    ($($arg:tt)*) => {
        if !lines_mode() {
            crate::text::say(format_args!($($arg)*));
        }
    };
}

/// Prints one line for the window. A failure is ignored: if the window is gone, the run file still has to be
/// finished.
fn print_line(line: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", crate::text::json_line(line));
    let _ = out.flush();
}

/// Version of the run file format.
const RUN_FILE_VERSION: u32 = 1;
const SAMPLE_EVERY: Duration = Duration::from_millis(250);
/// A status line comes this often during the first minute of a test, then once a minute.
const STATUS_EVERY_SECS: f64 = 10.0;
/// The run file is saved to disk this often, so that a PC crash loses little of it.
const SAVE_EVERY: Duration = Duration::from_secs(60);
/// A load that takes longer than this to get ready counts as hung.
const READY_SECS: f64 = 90.0;
/// A load asked to stop gets this long before it is ended by force. Two other limits depend on it, and a change here
/// has to keep their order. The Core load gives up on a frame sooner than this after a stop (`STALL_SECS` in
/// loads/core/frame.rs), so that it ends by itself. The window waits longer than this for the engine's next line
/// before it ends the engine (`QUIET_SECS` in gui/src/session.rs), so that a load that doesn't stop is still
/// reported.
pub const STOP_SECS: f64 = 12.0;
/// The same when the system is about to end this program, which it does a few seconds after the notice.
const STOP_SECS_IN_A_HURRY: f64 = 3.0;
/// How long to wait for a process to go away after it ended or was ended by force. One that is stuck in the
/// driver may never go away.
const GONE_SECS: f64 = 2.0;
/// A turn of the engine's loop takes a twentieth of a second, unless a message comes sooner.
const TURN: Duration = Duration::from_millis(50);
/// If a turn takes this long, the engine was held up.
const HELD_UP_SECS: f64 = 1.0;
/// A video load whose session start hangs is started again. After this many hangs in a row it is left out.
const VIDEO_TRIES: u32 = 3;
/// A video load that has run this long counts as working, and earlier hangs are forgotten.
const WORKING_SECS: f64 = 60.0;
/// Recording the video references usually takes well under a minute. Give up after this long.
const REFERENCE_LIMIT_SECS: f64 = 180.0;
/// How many lines of the loads' output that aren't messages a run file keeps.
const STRANGE_LINES_KEPT: u32 = 20;
/// After a load hung, crashed or met a driver error, wait up to this long for Windows to log the driver's side.
/// The log entry for a driver reset can come 20 seconds after the card stopped answering.
const EVENT_WAIT_SECS: f64 = 25.0;

/// What two of the variables set (`crate::variables`).
struct Knobs {
    /// `STRESS_FAKE=xbar=error@5;sys=hang@2`: pretend loads with these scripts instead of the real ones
    /// (loads/fake.rs).
    fake: Option<HashMap<String, String>>,
    /// `STRESS_HANG_SECS`: a running load that says nothing for this long counts as hung.
    hang_secs: f64,
}

impl Knobs {
    fn from_env() -> Knobs {
        // With a value that isn't understood, all loads are still pretend ones.
        let fake = variables::FAKE.is_set().then(|| variables::FAKE.get().unwrap_or_default()).map(|spec| spec.split(';').filter_map(|part| part.split_once('=')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect());
        Knobs { fake, hang_secs: variables::HANG_SECS.number().unwrap_or(20.0) }
    }
}

/// A process the engine can start.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Proc {
    Load(Load),
    /// Records the video references, then ends.
    VideoRef,
}

impl Proc {
    fn load(self) -> Load {
        match self {
            Proc::Load(load) => load,
            Proc::VideoRef => Load::Video,
        }
    }
    fn key(self) -> &'static str {
        match self {
            Proc::Load(load) => load.key(),
            Proc::VideoRef => "video-ref",
        }
    }
}

struct Running {
    id: u32,
    proc: Proc,
    child: Child,
    /// Closing this asks the load to stop.
    stdin: Option<ChildStdin>,
    ready: bool,
    stopping: bool,
    /// It counts as hung, so it is ended by force.
    hung: bool,
    /// The load said `done` or `fatal`, so its exit is expected.
    finished: bool,
    started: Instant,
    last_message: Instant,
    /// The last speed it reported.
    latest: Option<f64>,
    printed: Printed,
}

/// What a process prints apart from its messages, such as a panic or a report of Vulkan's validation layer. The
/// first and last lines are kept for the run file.
struct Printed {
    lines: Arc<Mutex<Vec<String>>>,
    /// Closed once the process prints no more.
    ended: Receiver<()>,
}

impl Printed {
    const FIRST: usize = 20;
    const LAST: usize = 20;

    fn read(output: impl Read + Send + 'static) -> Printed {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let (reading, ended) = channel();
        let kept = lines.clone();
        std::thread::spawn(move || {
            let _reading: Sender<()> = reading;
            let (mut output, mut line) = (BufReader::new(output), Vec::new());
            while output.read_until(b'\n', &mut line).is_ok_and(|bytes| bytes > 0) {
                let mut kept = kept.lock().unwrap();
                if kept.len() == Self::FIRST + Self::LAST {
                    kept.remove(Self::FIRST);
                }
                kept.push(String::from_utf8_lossy(&line).trim_end().chars().take(500).collect());
                line.clear();
            }
        });
        Printed { lines, ended }
    }

    /// Adds it to this line of the run file. Waits at most this long for the rest of the output.
    fn add_to(&self, line: &mut Value, wait: Duration) {
        let _ = self.ended.recv_timeout(wait);
        let lines = std::mem::take(&mut *self.lines.lock().unwrap());
        if !lines.is_empty() {
            line["printed"] = json!(lines);
        }
    }
}

enum Event {
    /// A line of a process's output, and when it came.
    Line(u32, String, Instant),
    Closed(u32),
}

/// What the run knows about one load.
#[derive(Default)]
struct LoadState {
    /// Seconds it ran in the test, ready and being checked.
    tested_secs: f64,
    /// Why it isn't running. A load in this state isn't started again in this run.
    cannot_run: Option<Reason>,
    /// How many times in a row it was ended because a session start hung.
    stuck_in_a_row: u32,
    /// Reports of wrong data that didn't end the test.
    counted: u32,
    /// Speeds that it reported in this step, also before it was started again.
    speeds: Vec<f64>,
    /// How many of `speeds` the last status line covered.
    shown: usize,
}

/// Why a run ended before the test was stopped.
enum End {
    Error { load: Load, kind: ErrorKind, detail: String, during: String, after_secs: f64 },
    /// The user stopped it before the test began.
    Stopped,
}

struct Step {
    procs: Vec<Proc>,
    /// The test itself runs until the user stops it. Its time counts as test time, and status lines are shown.
    /// Any other step lasts until its processes have ended.
    is_test: bool,
}

/// What the run is doing until every load is ready, which is when the test begins.
const PREPARING_VIDEO_STEP: &str = "preparing the Video load";
const STARTING_THE_LOADS: &str = "starting the loads";

/// Average speed per load over a step, by `Load::index`.
type Speeds = [Option<f64>; Load::ALL.len()];

struct RunFile {
    file: Option<File>,
    /// Marks the file as being written, until the run is over. A file without an end and without this mark belongs to
    /// a run that didn't finish.
    _writing: Option<os::Writing>,
    path: PathBuf,
    folder: PathBuf,
    start: Instant,
    /// Some of the run isn't in its file: the file couldn't be created, or the disk had no room for a line.
    lost: bool,
    /// The last line may be there only in part.
    cut_off: bool,
}

impl RunFile {
    /// `now` is when the run started, which the file's name begins with.
    fn create(folder: &Path, test: &str, now: &os::LocalTime) -> RunFile {
        // Another run of this test may have been started in the same second. Its file is left alone.
        let mut nth = 1;
        let (path, file) = loop {
            let path = folder.join(crate::history::file_name(now, test, nth));
            match std::fs::create_dir_all(folder).and_then(|_| os::create_run_file(&path)) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && path.exists() && nth < 1000 => nth += 1,
                file => break (path, file),
            }
        };
        let why = file.as_ref().err().map(|e| e.to_string());
        let (file, writing) = file.ok().unzip();
        let mut run_file = RunFile { file, _writing: writing.flatten(), path, folder: folder.to_path_buf(), start: Instant::now(), lost: false, cut_off: false };
        match why {
            Some(why) => {
                run_file.lose(&why);
                say!("{}", crate::text::not_saved(&folder.display().to_string()));
            }
            None if lines_mode() => print_line(&json!({"type": "run_file", "path": run_file.path.display().to_string()})),
            None => {}
        }
        run_file
    }

    /// Reports once that some of the run couldn't be saved.
    fn lose(&mut self, why: &str) {
        if !std::mem::replace(&mut self.lost, true) && lines_mode() {
            print_line(&json!({"type": "not_saved", "folder": self.folder.display().to_string(), "path": self.path.display().to_string(), "why": why}));
        }
    }

    /// Appends one line. `to_disk` makes sure it survives a PC crash right after.
    fn write(&mut self, kind: &str, fields: Value, to_disk: bool) {
        if self.file.is_none() && !lines_mode() {
            return;
        }
        let mut line = json!({"t": (self.start.elapsed().as_secs_f64() * 100.0).round() / 100.0, "type": kind});
        if let (Some(line), Value::Object(fields)) = (line.as_object_mut(), fields) {
            line.extend(fields);
        }
        // The line is written to the file before it is printed, so a printed line is always in the file. The wait
        // for the disk comes last, so that a slow disk doesn't hold up the window.
        let written = self.file.as_mut().map(|file| {
            // Written in one piece, and on a line of its own even if the last one was cut off.
            let text = format!("{}{line}\n", if self.cut_off { "\n" } else { "" });
            let written = file.write_all(text.as_bytes());
            self.cut_off = written.is_err();
            written
        });
        if lines_mode() {
            print_line(&line);
        }
        if let (Some(file), Some(written)) = (&mut self.file, written) {
            if let Err(e) = written.and_then(|()| if to_disk { on_the_disk(file) } else { Ok(()) }) {
                self.lose(&e.to_string());
            }
        }
    }
}

struct Engine {
    knobs: Knobs,
    stop_on_error: bool,
    for_secs: Option<f64>,
    /// When a counted error was last forced to disk. There can be many a second, so not each one is.
    last_counted_save: Option<Instant>,
    file: RunFile,
    /// The sensors, and the XBAR and SYS clocks, which the sensors don't have.
    watch: Watch,
    /// What was measured of each of them in the last second, for the status line.
    measured: [LastSecond; Clock::ALL.len()],
    /// The mean of that, by `Clock::index`. None for a clock that the latest reading doesn't have.
    measured_mhz: [Option<f64>; Clock::ALL.len()],
    sender: Sender<Event>,
    events: Receiver<Event>,
    running: Vec<Running>,
    next_id: u32,
    /// Where the video references of this run are kept, once the folder is made.
    references: Option<PathBuf>,
    loads: [LoadState; Load::ALL.len()],
    sample: Sample,
    last_save: Instant,
    /// What the run is doing, for an error's record: `THE_TEST`, or what comes before it.
    during: &'static str,
    /// When the test began, which is when every load was ready. Moved later by each pause of the engine.
    began: Option<Instant>,
    /// When the test was over and its loads were asked to stop. An error found after that gets this time. Moved
    /// later by each pause of the engine from then on.
    over: Option<Instant>,
    /// When the engine's loop last came round. Shows whether it was held up.
    last_turn: Instant,
    /// A load was ended by force without having had its time to stop, because the system was ending the program.
    /// Its last check wasn't made, so the run didn't finish, if its test had begun.
    cut_short: bool,
    /// How many lines of the loads' output were not, or not only, messages that the engine knows.
    strange_lines: u32,
}

/// The folder that the command line named for the runs (`--runs`).
static RUNS_FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// Runs are saved in this folder from now on, and listed from it. Call it once, before `runs_folder`.
pub fn keep_runs_in(folder: PathBuf) {
    let _ = RUNS_FOLDER.set(folder);
}

/// Where run files go: the folder that the command line named, or the folder `runs` next to the program.
pub fn runs_folder() -> PathBuf {
    RUNS_FOLDER.get().cloned().unwrap_or_else(|| std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default().join("runs"))
}

/// Runs the test until the user stops it or it finds an error, and returns the exit code.
pub fn run(test: &Test, options: Options) -> i32 {
    LINES.store(options.report == Report::Lines, Ordering::Relaxed);
    let knobs = Knobs::from_env();
    let tied = os::tie_children_to_me();
    os::watch_for_interrupt();
    os::INTERRUPTED.store(false, Ordering::Relaxed);
    if lines_mode() && options.for_secs.is_none() {
        // The window asks for a stop by closing this program's input. That also happens if the window goes away.
        std::thread::spawn(|| {
            let mut buf = [0u8; 64];
            let mut stdin = std::io::stdin();
            while let Ok(1..) = stdin.read(&mut buf) {}
            os::INTERRUPTED.store(true, Ordering::Relaxed);
        });
    }

    // The driver may not answer, so this waits only so long, and only a moment more once the test is to stop.
    let (watch, opened) = Watch::start(os::interrupted);
    if opened.no_sensors.is_some() {
        say!("{NO_SENSORS}");
    }
    let (gpu, driver) = (&opened.gpu, &opened.driver);
    let card = card_and_driver(gpu, driver);
    if !card.is_empty() {
        say!("{card}");
    }
    // The variables that are set for this run, for its file and its result.
    let set = variables::set_for_a_run();
    let not_known = variables::not_known();
    not_known.iter().for_each(|name| say!("{}", not_a_variable(name)));
    let not_understood = variables::not_understood();
    not_understood.iter().for_each(|(name, value)| say!("{}", not_a_value(name, value)));

    let runs = runs_folder();
    if !lines_mode() {
        // The window lists such a run as one that didn't finish.
        report_unfinished_run(&runs);
    }
    // The file's name and its first line get the same reading of the clock. With two, they could differ by a second.
    let now = os::local_time();
    let mut file = RunFile::create(&runs, test.name, &now);
    let mut start = json!({"v": RUN_FILE_VERSION, "app": env!("CARGO_PKG_VERSION"), "gpu": gpu, "driver": driver, "test": test.name,
        "started": now.written(),
        "loads": test.loads.iter().map(|l| l.key()).collect::<Vec<_>>(), "stop_on_error": options.stop_on_error,
        "clocks": opened.clocks.iter().map(|clock| clock.key()).collect::<Vec<_>>(),
        "variables": set.iter().map(|(name, value)| (name.to_string(), json!(value))).collect::<serde_json::Map<String, Value>>()});
    if let Some(total) = opened.card_memory_mib {
        start["card_memory_mib"] = json!(total);
    }
    file.write("run_start", start, true);
    if let Some(why) = &opened.no_sensors {
        file.write("no_sensors", json!({"why": why}), false);
    }
    // The system didn't tie the loads to this process. One that hangs could run on if this process is ended by force.
    if let Err(why) = &tied {
        file.write("loads_not_tied", json!({"why": why}), false);
    }
    for name in not_known {
        file.write("unknown_variable", json!({"name": name}), false);
    }
    for (name, value) in not_understood {
        file.write("variable_not_understood", json!({"name": name, "value": value}), false);
    }
    for clock in Clock::ALL {
        if let Some(why) = &opened.why_not[clock.index()] {
            file.write("clock_not_read", json!({"clock": clock.key(), "why": why}), false);
        }
    }

    let (sender, events) = channel();
    remove_old_references();
    let mut engine = Engine { knobs, stop_on_error: options.stop_on_error, for_secs: options.for_secs, last_counted_save: None, file, watch, measured: Default::default(), measured_mhz: Default::default(), sender, events, running: Vec::new(), next_id: 0, references: None, loads: Default::default(), sample: Sample::default(), last_save: Instant::now(), during: STARTING_THE_LOADS, began: None, over: None, last_turn: Instant::now(), cut_short: false, strange_lines: 0 };
    os::keep_awake(true);
    let ended = engine.run_test(test);
    // A test that ran to its end has noted when that was. One that an error ended, or that never began, is over here.
    engine.over.get_or_insert_with(Instant::now);
    // An error is reported before the loads are stopped, which can take a few seconds. Without an error the result
    // has to wait, since a load's last check comes after it was asked to stop.
    let ended = if matches!(ended, Err(End::Error { .. })) { ended } else { engine.stop_all().and(ended) };
    let outcome = engine.outcome(test, ended);
    say!("\n{}", outcome.text());
    if let Some(set) = modified_test(&set.iter().map(|(name, _)| *name).collect::<Vec<_>>()) {
        say!("{set}");
    }
    if let Outcome::Error { load, kind, detail, during, after_secs, .. } = &outcome {
        engine.file.write("test_error", json!({"load": load.key(), "kind": kind.key(), "during": during, "after_secs": after_secs, "detail": detail}), true);
    }
    let _ = engine.stop_all(); // the first error is the test's; what else is found is in the run file
    engine.finish(test, &outcome);
    os::keep_awake(false);
    os::stop_watching();
    if let Some(references) = &engine.references {
        let _ = std::fs::remove_dir_all(references);
    }
    // No write fails when the file is removed or moved away while it is written.
    if engine.file.file.is_some() && matches!(engine.file.path.try_exists(), Ok(false)) {
        engine.file.lose("the file is no longer there");
    }
    if !engine.file.lost {
        say!("Saved to {}", engine.file.path.display());
    } else if engine.file.file.is_some() {
        say!("{}", crate::text::not_saved(&engine.file.folder.display().to_string()));
    }
    outcome.exit_code()
}

impl Engine {
    fn run_test(&mut self, test: &Test) -> Result<(), End> {
        if test.loads.contains(&Load::Video) {
            // The Video load compares against what this card's encoder and decoder produce at the start of the run.
            say!("{PREPARING}");
            self.during = PREPARING_VIDEO_STEP;
            match new_references_folder() {
                Ok(folder) => {
                    self.references = Some(folder);
                    self.step(Step { procs: vec![Proc::VideoRef], is_test: false }).map(|_| ())?
                }
                // The path is left out, since it has the user's name in it.
                Err(e) => self.cannot_run(Load::Video, Reason::CouldNotStart, format!("couldn't create a folder for temporary files ({e})")),
            }
        }

        let loads: Vec<Load> = test.loads.iter().copied().filter(|l| self.loads[l.index()].cannot_run.is_none()).collect();
        if loads.is_empty() {
            return Ok(());
        }
        say!("Running {}. {}", names(&loads), how_to_stop(os::ctrl_c()));
        self.during = STARTING_THE_LOADS;
        self.file.write("test_start", json!({"loads": loads.iter().map(|l| l.key()).collect::<Vec<_>>()}), true);
        let speeds = self.step(Step { procs: loads.iter().map(|l| Proc::Load(*l)).collect(), is_test: true })?;
        // The test is over at this moment, and not when its end has reached the disk: the engine can be held up
        // while it writes that.
        self.over = Some(Instant::now());
        let speeds: serde_json::Map<String, Value> = Load::ALL.iter().filter_map(|l| Some((l.key().to_string(), json!(round1(speeds[l.index()]?))))).collect();
        self.file.write("test_end", json!({"speeds": speeds}), true);
        Ok(())
    }

    /// Makes exactly the step's processes run, then watches them until the step ends.
    fn step(&mut self, step: Step) -> Result<Speeds, End> {
        let can_run = |engine: &Engine, p: &Proc| engine.loads[p.load().index()].cannot_run.is_none();
        let mut wanted: Vec<Proc> = step.procs.iter().copied().filter(|p| can_run(self, p)).collect();
        let extra: Vec<u32> = self.running.iter().filter(|r| !wanted.contains(&r.proc)).map(|r| r.id).collect();
        self.stop(&extra)?;
        for proc in &wanted {
            if !self.running.iter().any(|r| r.proc == *proc) {
                self.start(*proc);
            }
        }

        for state in &mut self.loads {
            (state.speeds, state.shown) = (Vec::new(), 0);
        }
        let mut step_start = Instant::now();
        let mut last_sample = Instant::now();
        self.last_turn = Instant::now();
        let mut next_status = STATUS_EVERY_SECS;
        'turns: loop {
            if os::interrupted() {
                if step.is_test {
                    break;
                }
                return Err(End::Stopped);
            }
            // Every message that is waiting is taken in this turn. With one a turn they would queue up where a
            // reading of the sensors takes as long as the time between two readings, and an error would be late.
            let mut event = match self.events.recv_timeout(TURN) {
                Ok(event) => Some(event),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => unreachable!("the engine holds a sender"),
            };
            let taking = Instant::now();
            while let Some(waiting) = event.take() {
                // A pause of the engine is taken off first, so that it isn't added to an error's time.
                let held = self.held_up();
                (step_start, last_sample) = (step_start + held, last_sample + held);
                match self.handle(waiting) {
                    Err(End::Stopped) if step.is_test => break 'turns,
                    result => result?,
                }
                // Loads that send without a pause don't keep the engine from the rest of its turn.
                if taking.elapsed() < TURN {
                    event = self.events.try_recv().ok();
                }
            }
            let held = self.held_up();
            (step_start, last_sample) = (step_start + held, last_sample + held);
            wanted.retain(|p| can_run(self, p));
            if wanted.is_empty() {
                break; // nothing in this step can run
            }
            if !step.is_test {
                if !wanted.iter().any(|p| self.running.iter().any(|r| r.proc == *p)) {
                    break; // they have all ended
                }
                if step_start.elapsed().as_secs_f64() > REFERENCE_LIMIT_SECS {
                    for proc in &wanted {
                        self.kill(*proc, "took too long");
                        self.cannot_run(proc.load(), Reason::TookTooLong, format!("{} took more than {REFERENCE_LIMIT_SECS:.0} seconds", self.during));
                    }
                    break;
                }
            }
            let all_ready = wanted.iter().all(|p| self.running.iter().any(|r| r.proc == *p && r.ready));
            if step.is_test && self.began.is_none() && all_ready {
                (self.began, self.during) = (Some(Instant::now()), THE_TEST);
            }

            if last_sample.elapsed() >= SAMPLE_EVERY {
                let dt = last_sample.elapsed().as_secs_f64();
                last_sample = Instant::now();
                self.take_sample();
                if self.began.is_some() {
                    for r in self.running.iter().filter(|r| r.ready && !r.stopping) {
                        self.loads[r.proc.load().index()].tested_secs += dt;
                    }
                }
                // Writing the sample can hold the engine up, too.
                last_sample += self.held_up();
                self.check_for_hangs()?;
            }
            if self.began.is_none() {
                continue;
            }
            let elapsed = self.after_secs();
            if self.for_secs.is_some_and(|limit| elapsed >= limit) {
                break;
            }
            if elapsed >= next_status {
                next_status += if next_status < 60.0 { STATUS_EVERY_SECS } else { 60.0 };
                if !lines_mode() {
                    let status = self.status_line(elapsed);
                    say!("  {status}");
                }
            }
        }

        let mut speeds = Speeds::default();
        for (speed, state) in speeds.iter_mut().zip(&self.loads) {
            // Skip the first two readings (the card is still speeding up), unless that leaves nothing.
            let settled = if state.speeds.len() > 4 { &state.speeds[2..] } else { &state.speeds[..] };
            if !settled.is_empty() {
                *speed = Some(settled.iter().sum::<f64>() / settled.len() as f64);
            }
        }
        Ok(speeds)
    }

    /// Starts a process. If that fails, its load is left out.
    fn start(&mut self, proc: Proc) {
        let mut command = match std::env::current_exe() {
            Ok(exe) => Command::new(exe),
            Err(e) => return self.cannot_run(proc.load(), Reason::CouldNotStart, format!("couldn't start it ({e})")),
        };
        command.arg("load");
        if let Some(fake) = &self.knobs.fake {
            let script = fake.get(proc.key()).map(String::as_str).unwrap_or(if proc == Proc::VideoRef { "done@0.3" } else { "" });
            command.args(["fake", "--as", proc.load().key(), "--script", script, "--file"]).arg(&self.file.path);
        } else {
            let references = self.references.clone().unwrap_or_default();
            match proc {
                Proc::Load(Load::Xbar) => command.arg("xbar"),
                Proc::Load(Load::Sys) => command.arg("sys"),
                // The Core load ends at the first frame whose drawings differ, unless it gets this argument.
                Proc::Load(Load::Core) => command.args(if self.stop_on_error { &["core"][..] } else { &["core", "--keep-going"][..] }),
                Proc::Load(Load::Video) => command.args(["video", "--dir"]).arg(references),
                Proc::VideoRef => command.args(["video-ref", "--dir"]).arg(references),
            };
        }
        let mut child = match command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
            Ok(child) => child,
            Err(e) => return self.cannot_run(proc.load(), Reason::CouldNotStart, format!("couldn't start it ({e})")),
        };
        let (id, stdout, sender) = (self.next_id, child.stdout.take().unwrap(), self.sender.clone());
        self.next_id += 1;
        std::thread::spawn(move || {
            // Read as bytes, since output that isn't valid text would end a reader of lines.
            let (mut out, mut line) = (BufReader::new(stdout), Vec::new());
            while out.read_until(b'\n', &mut line).is_ok_and(|bytes| bytes > 0) {
                if sender.send(Event::Line(id, String::from_utf8_lossy(&line).into_owned(), Instant::now())).is_err() {
                    return;
                }
                line.clear();
            }
            let _ = sender.send(Event::Closed(id));
        });
        let stdin = child.stdin.take();
        let printed = Printed::read(child.stderr.take().unwrap());
        self.file.write("load_start", json!({"load": proc.key()}), false);
        self.running.push(Running { id, proc, child, stdin, ready: false, stopping: false, hung: false, finished: false, started: Instant::now(), last_message: Instant::now(), latest: None, printed });
    }

    /// Ends a process by force.
    fn kill(&mut self, proc: Proc, why: &str) {
        let ended: Vec<Running> = self.running.extract_if(.., |r| r.proc == proc).collect();
        for mut r in ended {
            let mut line = json!({"load": r.proc.key(), "why": why});
            r.printed.add_to(&mut line, Duration::ZERO);
            self.file.write("load_killed", line, false);
            let _ = r.child.kill();
            wait_for(&mut r.child);
        }
    }

    /// Asks these processes to stop, and waits until they are gone. Their last messages count, since a load's last
    /// check comes after it was asked to stop. Returns the first error, after all of them are stopped.
    fn stop(&mut self, ids: &[u32]) -> Result<(), End> {
        let hung: Vec<Proc> = self.running.iter().filter(|r| r.hung && ids.contains(&r.id)).map(|r| r.proc).collect();
        hung.into_iter().for_each(|proc| self.kill(proc, "hung"));
        for r in self.running.iter_mut().filter(|r| ids.contains(&r.id)) {
            r.stopping = true;
            r.stdin = None;
        }
        let mut found = Ok(());
        let mut asked = Instant::now();
        self.last_turn = Instant::now();
        while self.running.iter().any(|r| ids.contains(&r.id)) {
            if let Ok(event) = self.events.recv_timeout(TURN) {
                found = found.and(self.handle(event));
            }
            asked += self.held_up();
            let in_a_hurry = os::about_to_be_ended();
            if asked.elapsed().as_secs_f64() < if in_a_hurry { STOP_SECS_IN_A_HURRY } else { STOP_SECS } {
                continue;
            }
            let late: Vec<(Proc, bool, bool, f64)> = self.running.iter().filter(|r| ids.contains(&r.id)).map(|r| (r.proc, r.ready, r.finished, r.last_message.elapsed().as_secs_f64())).collect();
            for (proc, ready, finished, silent) in late {
                self.kill(proc, "didn't stop when asked");
                // A load that was still getting ready, within its time for that, may be busy setting up and not
                // have heard the stop. Nothing is known against it.
                if !ready {
                    continue;
                }
                // When the system ends the program there is less time, so only a load that was already silent
                // counts as hung. Another one was cut off, unless it had said that it was done: its last check was
                // made then, and only its process stayed.
                if !in_a_hurry || silent > 2.0 * STOP_SECS_IN_A_HURRY {
                    found = found.and(Err(self.error(proc.load(), ErrorKind::Hung, "it didn't stop when asked".to_string())));
                } else if !finished {
                    self.cut_short = true;
                }
            }
        }
        found
    }

    fn stop_all(&mut self) -> Result<(), End> {
        let all: Vec<u32> = self.running.iter().map(|r| r.id).collect();
        self.stop(&all)
    }

    /// An error of this load, at this moment of the run.
    fn error(&self, load: Load, kind: ErrorKind, detail: String) -> End {
        End::Error { load, kind, detail, during: self.during.to_string(), after_secs: self.after_secs() }
    }

    /// Seconds of the test so far, or until it was over. 0 before it has begun.
    fn after_secs(&self) -> f64 {
        self.began.map_or(0.0, |began| self.over.unwrap_or_else(Instant::now).saturating_duration_since(began).as_secs_f64())
    }

    /// Called at every turn of the engine's loop. If the turn took far longer than usual, the engine was held up:
    /// the PC slept, or a disk, a console or the sensors kept it waiting. That time counts neither as silence of
    /// the loads nor as time tested. Returns how long it was.
    fn held_up(&mut self) -> Duration {
        let turn = self.last_turn.elapsed();
        self.last_turn = Instant::now();
        if turn.as_secs_f64() < HELD_UP_SECS {
            return Duration::ZERO;
        }
        for r in &mut self.running {
            r.last_message += turn;
            r.started += turn;
        }
        if let Some(began) = &mut self.began {
            *began += turn;
        }
        if let Some(over) = &mut self.over {
            *over += turn;
        }
        self.file.write("held_up", json!({"secs": round1(turn.as_secs_f64())}), false);
        self.last_turn = Instant::now();
        turn
    }

    fn handle(&mut self, event: Event) -> Result<(), End> {
        match event {
            Event::Closed(id) => {
                let Some(position) = self.running.iter().position(|r| r.id == id) else { return Ok(()) };
                let mut r = self.running.remove(position);
                // If this is an error, it gets the time of this moment: finding out how the process ended, and
                // whether this program is being ended too, takes a while.
                let after_secs = self.after_secs();
                let status = wait_for(&mut r.child);
                let said = status.map_or("it is still ending".to_string(), |status| status.to_string());
                let mut line = json!({"load": r.proc.key(), "exit": said});
                // The process has ended, but its last output may not have arrived yet.
                r.printed.add_to(&mut line, Duration::from_millis(500));
                self.file.write("load_end", line, false);
                if r.finished {
                    return Ok(());
                }
                if status.is_some_and(os::ended_from_outside) {
                    // Closing the terminal can end the loads directly, a moment before this program hears of it.
                    let ended = Instant::now();
                    while ended.elapsed() < Duration::from_millis(500) {
                        if os::interrupted() {
                            // That is no error of the load. But one that was at work was cut off before the check
                            // that it makes when it is asked to stop, so the run didn't finish.
                            self.cut_short |= r.ready;
                            return if r.stopping { Ok(()) } else { Err(End::Stopped) };
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
                Err(End::Error { load: r.proc.load(), kind: ErrorKind::Crashed, detail: said, during: self.during.to_string(), after_secs })
            }
            Event::Line(id, text, came) => {
                let Some(proc) = self.running.iter().find(|r| r.id == id).map(|r| r.proc) else { return Ok(()) };
                let (messages, mut strange) = messages_in(&text);
                let mut found = Ok(());
                for message in &messages {
                    match self.message(id, message, came) {
                        Ok(known) => strange |= !known,
                        Err(end) => found = found.and(Err(end)),
                    }
                }
                // Kept, so that damage to a load's output shows in the run file. Only the first few of a run.
                if strange && self.strange_lines < STRANGE_LINES_KEPT {
                    self.strange_lines += 1;
                    self.file.write("not_a_message", json!({"load": proc.key(), "text": text.trim_end().chars().take(500).collect::<String>()}), false);
                }
                found
            }
        }
    }

    /// Takes one message of a load. Returns whether its type is one that the engine knows.
    fn message(&mut self, id: u32, message: &Value, came: Instant) -> Result<bool, End> {
        // An earlier message on the same line may have ended the process.
        let Some(r) = self.running.iter_mut().find(|r| r.id == id) else { return Ok(true) };
        // The load said it when the line came, which can be a moment before the engine gets to it. A pause of the
        // engine has moved the time on already.
        r.last_message = r.last_message.max(came);
        let (proc, load, stopping) = (r.proc, r.proc.load(), r.stopping);
        let text_of = |field: &str| message[field].as_str().unwrap_or("").to_string();
        match message["type"].as_str().unwrap_or("") {
            "ready" => {
                r.ready = true;
                self.file.write("load_ready", json!({"load": proc.key(), "info": text_of("info")}), false);
            }
            "progress" => {
                if let Some(speed) = message["speed"].as_f64() {
                    r.latest = Some(speed);
                    self.loads[load.index()].speeds.push(speed);
                }
                if r.started.elapsed().as_secs_f64() > WORKING_SECS {
                    self.loads[load.index()].stuck_in_a_row = 0;
                }
            }
            "segment" => {
                // A new part of the load is about to start. The load waits for the answer, which is sent once
                // this is on disk.
                let mut fields = json!({"load": load.key()});
                if let (Some(fields), Value::Object(message)) = (fields.as_object_mut(), message.clone()) {
                    fields.extend(message.into_iter().filter(|(k, _)| k != "type"));
                }
                self.file.write("segment", fields, true);
                if let Some(stdin) = &mut r.stdin {
                    let _ = stdin.write_all(b"\n").and_then(|()| stdin.flush());
                }
            }
            "done" => {
                r.finished = true;
                if proc == Proc::VideoRef {
                    self.loads[load.index()].stuck_in_a_row = 0;
                }
                // Only the recording of the video references is expected to end.
                if !stopping && matches!(proc, Proc::Load(_)) {
                    return Err(self.error(load, ErrorKind::Crashed, "it ended without being asked to".to_string()));
                }
            }
            // Wrong data. It ends the test or is counted, whichever of the two the load sends. The XBAR, SYS and
            // Video loads always go on after reporting it. The Core load goes on only if it was told to, and then
            // sends `counted`.
            "counted" | "error" => {
                let mut fields = json!({"load": load.key(), "kind": "wrong_data"});
                if let (Some(fields), Value::Object(message)) = (fields.as_object_mut(), message.clone()) {
                    fields.extend(message.into_iter().filter(|(k, _)| k != "type"));
                }
                if self.stop_on_error {
                    self.file.write("error", fields, true);
                    return Err(self.error(load, ErrorKind::WrongData, text_of("what")));
                }
                // On disk at once, but not more often than once a second.
                let to_disk = self.last_counted_save.is_none_or(|last| last.elapsed() >= Duration::from_secs(1));
                if to_disk {
                    self.last_counted_save = Some(Instant::now());
                }
                self.file.write("counted", fields, to_disk);
                self.loads[load.index()].counted += 1;
                // Printed once. The status line has the count.
                if self.loads[load.index()].counted == 1 {
                    say!("  {}: wrong data.", load.name());
                }
            }
            "stuck" => {
                // The driver didn't answer when a video session was started. That can happen at any
                // clocks, so it isn't counted as an error. End that load and start it again.
                self.file.write("load_stuck", json!({"load": proc.key(), "what": text_of("what")}), true);
                self.kill(proc, "stuck");
                if stopping {
                    return Ok(true);
                }
                let state = &mut self.loads[load.index()];
                state.stuck_in_a_row += 1;
                if state.stuck_in_a_row >= VIDEO_TRIES {
                    self.cannot_run(load, Reason::NotAnswering, format!("{}, {VIDEO_TRIES} times in a row", text_of("what")));
                } else {
                    say!("  {}: the driver didn't answer. Starting it again.", load.name());
                    self.start(proc);
                }
            }
            "fatal" => {
                r.finished = true;
                self.file.write("load_fatal", json!({"load": proc.key(), "kind": text_of("kind"), "msg": text_of("msg")}), true);
                if text_of("kind") == "driver_error" {
                    return Err(self.error(load, ErrorKind::DriverError, text_of("msg")));
                }
                // A reason that isn't known here becomes "couldn't start". The load's own words are kept.
                let reason = Some(Reason::from_key(&text_of("reason"))).filter(|reason| *reason != Reason::Unknown).unwrap_or(Reason::CouldNotStart);
                self.cannot_run(load, reason, text_of("msg"));
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Leaves a load out for the rest of the run. The user is told the reason, and the detail goes into the run file.
    fn cannot_run(&mut self, load: Load, reason: Reason, detail: String) {
        if self.loads[load.index()].cannot_run.is_none() {
            say!("  {} isn't running{}.", load.name(), reason.after_colon());
            self.file.write("load_left_out", json!({"load": load.key(), "reason": reason.key(), "detail": detail}), true);
            self.loads[load.index()].cannot_run = Some(reason);
        }
    }

    fn check_for_hangs(&mut self) -> Result<(), End> {
        let hang_secs = self.knobs.hang_secs;
        let Some(r) = self.running.iter_mut().find(|r| !r.stopping && !r.finished && if r.ready { r.last_message.elapsed().as_secs_f64() > hang_secs } else { r.started.elapsed().as_secs_f64() > READY_SECS }) else {
            return Ok(());
        };
        // Ended after the error was reported, since a process that is stuck in the driver may not go away.
        r.hung = true;
        let (load, ready) = (r.proc.load(), r.ready);
        let what = if ready { format!("it reported nothing for {hang_secs:.0} seconds") } else { format!("it wasn't ready after {READY_SECS:.0} seconds") };
        self.file.write("load_hung", json!({"load": load.key(), "what": what}), true);
        Err(self.error(load, ErrorKind::Hung, what))
    }

    /// The load's last speed. What the recording of the video references reports is not a speed of the Video load.
    fn latest_speed(&self, load: Load) -> Option<f64> {
        self.running.iter().find(|r| r.proc == Proc::Load(load) && r.ready)?.latest
    }

    fn take_sample(&mut self) {
        let reading = self.watch.read();
        self.sample = reading.sensors;
        let s = self.sample;
        // Values that the driver didn't give are left out.
        let said = [("temp", s.temp_c.map(|c| json!(c))), ("watts", s.watts.map(|w| json!(round1(w)))), ("core", s.core_mhz.map(|mhz| json!(mhz))), ("mem", s.mem_mhz.map(|mhz| json!(mhz))),
            ("video", s.video_mhz.map(|mhz| json!(mhz))), ("limit", s.limit.map(|limit| json!(limit))), ("pstate", s.pstate.map(|state| json!(state)))];
        let mut fields = Value::Object(said.into_iter().filter_map(|(name, value)| Some((name.to_string(), value?))).collect());
        // Saved in the run file and not shown.
        if let Some(used) = s.memory_used_mib {
            fields["memory_used_mib"] = json!(used);
        }
        // Single measurements. The screen shows the mean of a second (`LastSecond`).
        let (t, measured) = (self.file.start.elapsed().as_secs_f64(), reading.clocks);
        for clock in Clock::ALL {
            let mhz = measured[clock.index()];
            self.measured_mhz[clock.index()] = mhz.map(|mhz| self.measured[clock.index()].take(t, mhz));
            if let Some(mhz) = mhz {
                fields[clock.sample_key()] = json!(round1(mhz));
            }
        }
        for load in Load::ALL {
            if let Some(speed) = self.latest_speed(load) {
                fields[load.speed_key()] = json!(round1(speed));
            }
        }
        let save = self.last_save.elapsed() >= SAVE_EVERY;
        if save {
            self.last_save = Instant::now();
        }
        self.file.write("sample", fields, save);
    }

    /// One line with each load's average speed since the last such line, and the sensors.
    fn status_line(&mut self, elapsed: f64) -> String {
        let mut parts = vec![format!("{:>7}", clock(elapsed))];
        for load in Load::ALL {
            if !self.running.iter().any(|r| r.proc.load() == load && r.ready) {
                continue;
            }
            let state = &mut self.loads[load.index()];
            let recent = &state.speeds[state.shown..];
            if !recent.is_empty() {
                let speed = recent.iter().sum::<f64>() / recent.len() as f64;
                let wrong = if state.counted > 0 { format!(", wrong data {}", crate::text::times(state.counted)) } else { String::new() };
                parts.push(format!("{} {} {}{wrong}", load.name(), thousands(speed, load.speed_decimals()), load.speed_unit()));
            }
            state.shown = state.speeds.len();
        }
        let s = &self.sample;
        let mhz = |name: &str, mhz: Option<u32>| mhz.map(|mhz| format!("{name} {} MHz", thousands(mhz as f64, 0)));
        let sensors: Vec<String> = [s.temp_c.map(|c| format!("{c} C")), s.watts.map(|w| format!("{w:.0} W")), mhz("core", s.core_mhz), mhz("video", s.video_mhz)].into_iter().flatten().collect();
        if !sensors.is_empty() {
            parts.push(sensors.join("  "));
        }
        let measured: Vec<String> = Clock::ALL.iter().filter_map(|clock| Some(format!("{} {} MHz", clock.key(), thousands(self.measured_mhz[clock.index()]?, 0)))).collect();
        if !measured.is_empty() {
            parts.push(measured.join("  "));
        }
        parts.join("   ")
    }

    /// How the run ended. Times are rounded here as in the run file, so that a saved run gives the same text as
    /// the live one.
    fn outcome(&mut self, test: &Test, ended: Result<(), End>) -> Outcome {
        if let Err(End::Error { during, after_secs, .. }) = &ended {
            // The loads that ran until the error get its time, since they were last counted at the reading before it.
            for state in self.loads.iter_mut().filter(|state| during == THE_TEST && state.cannot_run.is_none() && (0.0..=1.0).contains(&(after_secs - state.tested_secs))) {
                state.tested_secs = round1(*after_secs);
            }
        }
        let state = |load: &Load| &self.loads[load.index()];
        // A test that went on after wrong data says how many times each load reported some, also if another error
        // ended it.
        let counted: Vec<Counted> = test.loads.iter().filter(|l| state(l).counted > 0).map(|l| Counted { load: *l, times: state(l).counted, tested_secs: state(l).tested_secs.round() }).collect();
        if let Err(End::Error { load, kind, detail, during, after_secs }) = ended {
            return Outcome::Error { load, kind, detail, during, after_secs: round1(after_secs), counted };
        }
        // Stopped by the user, or nothing was left to run.
        let loads: Vec<LoadTime> = test.loads.iter().map(|l| LoadTime { load: *l, tested_secs: state(l).tested_secs.round(), left_out: state(l).cannot_run }).collect();
        // A run that was cut off before its test began has tested nothing, so nothing of a test is missing. It ends
        // as one that the user stopped then.
        let cut_short = self.cut_short && self.began.is_some();
        if !counted.is_empty() {
            return Outcome::Counted { loads: counted, left_out: loads.into_iter().filter(|load| load.left_out.is_some()).collect(), finished: !cut_short };
        }
        if cut_short {
            return Outcome::Unfinished { test_secs: self.began.map(|_| self.after_secs().round()) };
        }
        Outcome::NoErrors(loads)
    }

    /// Ends the run file with the outcome. After an error, adds what Windows logged first. A run that didn't finish
    /// gets no end, which is how its file says so.
    fn finish(&mut self, test: &Test, outcome: &Outcome) {
        if let Outcome::Error { kind, .. } = outcome {
            self.record_driver_events(*kind != ErrorKind::WrongData);
        }
        let of_each = |value: &dyn Fn(&LoadState) -> Option<Value>| -> serde_json::Map<String, Value> { test.loads.iter().filter_map(|l| Some((l.key().to_string(), value(&self.loads[l.index()])?))).collect() };
        let tested = of_each(&|state| Some(json!(state.tested_secs.round())));
        let counted = of_each(&|state| (state.counted > 0).then(|| json!(state.counted)));
        let left_out: Vec<&str> = test.loads.iter().filter(|l| self.loads[l.index()].cannot_run.is_some()).map(|l| l.key()).collect();
        let mut end = match outcome {
            Outcome::Error { load, kind, during, after_secs, .. } => json!({"result": "error", "load": load.key(), "kind": kind.key(), "during": during, "after_secs": after_secs}),
            Outcome::Counted { finished: false, .. } | Outcome::Unfinished { .. } => return,
            Outcome::Counted { .. } => json!({"result": "errors_counted"}),
            Outcome::NoErrors(loads) => json!({"result": if Outcome::anything_ran(loads) { "no_errors" } else { "nothing_ran" }}),
            // This one comes only from reading a run file.
            Outcome::Other(_) => return,
        };
        // Always there: how long each load ran, what was counted, and which loads were left out.
        if !counted.is_empty() {
            end["counted"] = json!(counted);
        }
        end["tested_secs"] = json!(tested);
        end["left_out"] = json!(left_out);
        self.file.write("run_end", end, true);
    }
}

/// The messages in one line of a load's output, and whether the line has something else in braces. A message is a
/// JSON object with a `type`. A load prints each on a line of its own, but a library in its process may print on the
/// same line, before or after it, so every brace that can begin a message is tried as the start of one.
fn messages_in(line: &str) -> (Vec<Value>, bool) {
    let (mut messages, mut other, mut rest, mut tries) = (Vec::new(), false, line, 0);
    while let Some(at) = rest.find('{') {
        rest = &rest[at..];
        // A message begins with a brace and the quote of a name. Another brace, as of a printed matrix, is passed by
        // and isn't one of the tries.
        if !rest[1..].trim_start().starts_with('"') {
            (other, rest) = (true, &rest[1..]);
            continue;
        }
        let mut values = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
        match values.next() {
            Some(Ok(value)) => {
                rest = &rest[values.byte_offset()..];
                if value["type"].is_string() {
                    messages.push(value);
                } else {
                    other = true;
                }
            }
            // No JSON begins at this brace. A line of braces without end isn't worth reading to its end.
            _ => {
                (other, rest, tries) = (true, &rest[1..], tries + 1);
                if tries == 16 {
                    break;
                }
            }
        }
    }
    (messages, other)
}

/// Forces what was written onto the disk, where it survives a PC crash. Not every file system can do that.
fn on_the_disk(file: &File) -> std::io::Result<()> {
    match file.sync_all() {
        Err(e) if matches!(e.kind(), std::io::ErrorKind::Unsupported | std::io::ErrorKind::InvalidInput) => Ok(()),
        done => done,
    }
}

/// How a process ended, after it ended or was ended by force. None if it doesn't go away within `GONE_SECS`.
fn wait_for(child: &mut Child) -> Option<ExitStatus> {
    let waiting = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if waiting.elapsed().as_secs_f64() < GONE_SECS => std::thread::sleep(Duration::from_millis(5)),
            _ => return None,
        }
    }
}

impl Engine {
    /// Adds what Windows logged about the graphics driver during this run to the run file, word for word, and
    /// prints one line if there is something. With `wait`, gives Windows some time to log it first.
    fn record_driver_events(&mut self, wait: bool) {
        let since_run_start = |engine: &Engine| os::driver_events(engine.file.start.elapsed().as_secs() + 2);
        let mut events = since_run_start(self);
        if cfg!(windows) && wait && events.is_empty() {
            say!("  {CHECKING_THE_LOG}");
            self.file.write("waiting_for_log", json!({"secs": EVENT_WAIT_SECS}), false);
            let waiting = Instant::now();
            while events.is_empty() && waiting.elapsed().as_secs_f64() < EVENT_WAIT_SECS && !os::interrupted() {
                std::thread::sleep(Duration::from_secs(1));
                events = since_run_start(self);
            }
        }
        if !events.is_empty() {
            say!("  {WINDOWS_LOGGED}");
        }
        for event in events {
            self.file.write("windows_event", json!({"time": event.time, "source": event.source, "id": event.id, "text": event.text}), false);
        }
    }
}

/// If the newest run file has no end and nobody is writing it, prints that the last run didn't finish: the PC
/// probably crashed or restarted. The new run's file is the newest from then on, so this is printed once.
fn report_unfinished_run(folder: &Path) {
    let files = crate::history::run_files(folder);
    let Some(newest) = files.first().filter(|newest| !os::being_written(newest)) else { return };
    // An empty file, as a PC crash can leave one, doesn't name its test.
    let Ok(run) = Run::from_file(newest) else { return };
    if run.finished || run.test.is_empty() {
        return;
    }
    say!("The last run ({}) didn't finish: {}", run.test, newest.display());
    match &run.outcome {
        Some(Outcome::Unfinished { .. }) | None => {}
        // What it had found until then.
        Some(outcome) => say!("{}", outcome.in_a_list()),
    }
}

/// The folder of a run's video references, in the folder for temporary files, is named with this and the engine's
/// process number.
const REFERENCES: &str = "mogaki_references_";

/// Makes the folder for this run's video references: a new one, which only this user may read and write. A folder
/// that is there already is left alone, since it may be another user's, with links in it, and a number is added to
/// the name.
fn new_references_folder() -> std::io::Result<PathBuf> {
    let temp = std::env::temp_dir();
    std::fs::create_dir_all(&temp)?;
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut new = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut new, 0o700);
    let mut nth = 1;
    loop {
        let which = if nth == 1 { String::new() } else { format!("_{nth}") };
        let folder = temp.join(format!("{REFERENCES}{}{which}", std::process::id()));
        match new.create(&folder) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && nth < 100 => nth += 1,
            made => return made.map(|()| folder),
        }
    }
}

/// An engine that was ended from outside, or by a PC crash, leaves some hundred MB of references behind.
fn remove_old_references() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return };
    for entry in entries.flatten() {
        let of = entry.file_name().to_str().and_then(|name| name.strip_prefix(REFERENCES)?.split('_').next()?.parse::<u32>().ok());
        if of.is_some_and(|process| process != std::process::id() && !os::is_running(process)) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ERROR: &str = r#"{"type": "error", "count": 1, "what": "one wrong word"}"#;

    #[test]
    fn a_message_is_found_behind_any_number_of_braces_that_cannot_begin_one() {
        // A matrix as a library prints it, in sixteen groups of braces, and in a thousand.
        for groups in [16, 1000] {
            let matrix = (0..groups).map(|n| format!("{{{n}, {n}, {n}, {n}}}")).collect::<Vec<_>>().join(" ");
            let (messages, other) = messages_in(&format!("matrix: {matrix} {ERROR}\n"));
            assert!(messages.len() == 1 && messages[0]["what"] == "one wrong word" && other, "{groups} groups: {messages:?}");
        }
        // The same, and then braces that could begin a message and don't: the matrix has cost none of the tries.
        let (messages, _) = messages_in(&format!("{}{}{ERROR}\n", "{1, 0, 0, 0} ".repeat(16), r#"{"width" 4} "#.repeat(15)));
        assert_eq!(messages.len(), 1);
        // A line that is only a message doesn't count as having something else.
        assert!(matches!(messages_in(&format!("{ERROR}\n")), (messages, false) if messages.len() == 1));
    }

    #[test]
    fn a_line_that_is_made_to_be_slow_costs_no_time() {
        // Every brace of these lines can begin a message, and none does. The first is of objects that open and never
        // close: from each brace on, what follows reads as JSON, as deep as the reader goes. Read from every one
        // of its braces, it takes seconds in the fastest build.
        for part in [r#"{"a":"#, r#"{""#, r#"{"a": ""#] {
            let line = part.repeat(1_000_000);
            let reading = Instant::now();
            let (messages, other) = messages_in(&line);
            assert!(messages.is_empty() && other);
            assert!(reading.elapsed() < Duration::from_secs(1), "{:?} for a million times {part}", reading.elapsed());
        }
    }
}

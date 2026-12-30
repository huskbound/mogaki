//! Turns what is known about a run (`mogaki::run::Run`) into the GUI's texts.

use crate::{AppWindow, CardReading, LoadLine, Shown, Tests};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use mogaki::clocks::Clock;
use mogaki::run::{Column, LoadRow, LoadState, Run};
use mogaki::test::{Load, Test};
use mogaki::text::{card_words, clock, driver_words, not_saved, thousands, times, ErrorKind, LoadTime, Outcome, NOT_STARTED, NO_SENSORS, STOPPING, WINDOWS_LOGGED};

/// A number that the window shows of a run over time: a load's speed or a reading of the card. Each has a strip
/// in the chart, and a reading is also shown above the chart.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Kind {
    pub column: Column,
    pub title: &'static str,
    pub unit: &'static str,
    /// How many decimals the window shows.
    pub decimals: usize,
}

const XBAR_CLOCK: Kind = Kind { column: Column::XbarClock, title: "XBAR clock", unit: "MHz", decimals: 0 };
const SYS_CLOCK: Kind = Kind { column: Column::SysClock, title: "SYS clock", unit: "MHz", decimals: 0 };
const CORE_CLOCK: Kind = Kind { column: Column::Core, title: "Core clock", unit: "MHz", decimals: 0 };
const VIDEO_CLOCK: Kind = Kind { column: Column::Video, title: "Video clock", unit: "MHz", decimals: 0 };
const POWER: Kind = Kind { column: Column::Watts, title: "Power", unit: "W", decimals: 0 };
const TEMPERATURE: Kind = Kind { column: Column::Temp, title: "Temperature", unit: "°C", decimals: 0 };

/// The card's readings that are shown for a run, in the order they have above the chart and in it: the clock of
/// each load of the test, then power and temperature.
///
/// A clock is shown only with the load that tests it. The XBAR and SYS clocks are shown if the run measures them
/// (`Run::clocks`). A load that was left out before it ran has no clock here.
pub fn readings(run: &Run) -> Vec<Kind> {
    let clock = |load: Load| match load {
        Load::Core => Some(CORE_CLOCK),
        Load::Video => Some(VIDEO_CLOCK),
        Load::Xbar => run.clocks.contains(&Clock::Xbar).then_some(XBAR_CLOCK),
        Load::Sys => run.clocks.contains(&Clock::Sys).then_some(SYS_CLOCK),
    };
    let takes_part = |row: &&LoadRow| !matches!(row.state, LoadState::LeftOut(_)) || row.tested_secs > 0.0;
    run.loads.iter().filter(takes_part).filter_map(|row| clock(row.load)).chain([POWER, TEMPERATURE]).collect()
}

/// What this run of the window is doing, in a few words. Empty once it has ended.
///
/// After a click on Stop it is being stopped, though the engine may not have said so yet. One that is stuck never
/// does.
pub fn doing(ui: &AppWindow, run: &Run) -> String {
    let stopping = ui.global::<Tests>().get_stopping() && !run.ended() && run.waiting_for_log.is_none();
    if stopping { STOPPING.to_string() } else { run.status() }
}

/// How long each load has been tested, as shown while the test runs.
///
/// The engine's count grows in steps, at each reading, and a clock that showed it would run unevenly. So the
/// window shows the count at the moment up to which the chart is drawn (`chart::State::moment`), half a second
/// behind the engine. Once the test has ended, the engine's count is shown.
#[derive(Default)]
pub struct Tested {
    /// What was last shown for each load, by its row. A shown time never goes back.
    shown: Vec<f64>,
}

impl Tested {
    /// Each load's seconds at `moment`, in the order of the run's rows.
    pub fn at(&mut self, run: &Run, moment: f64) -> Vec<f64> {
        // The loads were last counted at the latest reading, but only while the test runs.
        let counting = run.test_began.is_some() && run.test_ended.is_none();
        let ahead = run.series.t.last().filter(|_| counting).map_or(0.0, |&counted_to| (counted_to - moment).max(0.0));
        self.shown.resize(run.loads.len(), 0.0);
        for (shown, row) in self.shown.iter_mut().zip(&run.loads) {
            let then = if row.state == LoadState::Running { row.tested_secs - ahead } else { row.tested_secs };
            // A load that isn't running stays at the engine's count. If it starts again, it waits there.
            *shown = then.max(*shown).min(row.tested_secs);
        }
        self.shown.clone()
    }
}

/// Each load's seconds as the engine counted them, in the order of the run's rows: for a run that isn't going on.
pub fn counted(run: &Run) -> Vec<f64> {
    run.loads.iter().map(|row| row.tested_secs).collect()
}

/// A tested time as text. While the test runs, a second counts once it is over, so the clocks show 1:00 when the
/// lines reach 1:00 in the chart. For a run that has ended it is rounded.
fn on_a_clock(run: &Run, secs: f64) -> String {
    clock(if run.ended() { secs } else { (secs + 1e-6).floor() })
}

/// How long the test has run: the longest time of any of its loads, so that it always agrees with the times next
/// to it. Empty until every load was ready.
fn test_clock(run: &Run, tested: &[f64]) -> SharedString {
    run.test_began.map(|_| on_a_clock(run, tested.iter().copied().fold(0.0, f64::max))).unwrap_or_default().into()
}

/// The time in a load's row. For a load that was left out, `load_line` puts the time in the state instead.
fn load_clock(run: &Run, row: &LoadRow, tested_secs: f64) -> SharedString {
    let left_out = matches!(row.state, LoadState::LeftOut(_));
    if left_out || (row.tested_secs == 0.0 && row.state != LoadState::Running) { SharedString::new() } else { on_a_clock(run, tested_secs).into() }
}

fn rows(ui: &AppWindow) -> ModelRc<LoadLine> {
    ui.global::<Shown>().get_loads()
}

/// Updates only the clocks of the run on the screen: the test's and each load's. Called at each frame while a test
/// runs (`refresh` in main.rs).
pub fn clocks(ui: &AppWindow, run: &Run, tested: &[f64]) {
    ui.global::<Shown>().set_clock(test_clock(run, tested));
    let loads = rows(ui);
    for (i, (row, &secs)) in run.loads.iter().zip(tested).enumerate() {
        let time = load_clock(run, row, secs);
        if let Some(line) = loads.row_data(i).filter(|line| line.time != time) {
            loads.set_row_data(i, LoadLine { time, ..line });
        }
    }
}

/// Shows the run. Texts that haven't changed are left alone, so only what changed is redrawn.
///
/// A test that wasn't `started` is shown as its run will be, without values (`Run::of`), so that nothing on the
/// screen moves when it is started.
///
/// `tested` is how long each load has been tested, by its row: `Tested::at` for the running test, `counted` for
/// any other run.
pub fn show(ui: &AppWindow, run: &Run, started: bool, tested: &[f64]) {
    let shown = ui.global::<Shown>();
    let title = Test::named(&run.test).map_or(run.test.clone(), |test| test.title.to_string());
    let mut heading = vec![title];
    if !run.started.is_empty() {
        heading.push(format!("started {}", run.started));
    }
    // The driver's part comes after the card's name as a text of its own. In a window that is too narrow for the
    // line, the name is then the part that is cut short.
    let heading_end = match (card_words(&run.gpu), driver_words(&run.driver)) {
        (Some(card), Some(driver)) => {
            heading.push(card);
            format!(", {driver}")
        }
        (card, driver) => {
            heading.extend(card.or(driver));
            String::new()
        }
    };
    shown.set_heading(heading.join("  ·  ").into());
    shown.set_heading_end(heading_end.into());
    shown.set_status(if started { doing(ui, run) } else { NOT_STARTED.to_string() }.into());
    shown.set_going(started && !run.ended());
    shown.set_clock(test_clock(run, tested));
    let loads = rows(ui);
    set_rows(loads.as_any().downcast_ref::<VecModel<LoadLine>>().expect("the window's lists are VecModels"), run.loads.iter().zip(tested).map(|(row, &secs)| load_line(run, row, secs, started)).collect());

    // The latest readings while the run goes on, the highest once it has ended. Before the first reading a dash is
    // shown, unless the run says that none will come.
    let has_readings = run.no_sensors.is_none() && (run.reading.is_some() || !run.ended());
    let reading = if run.ended() { Some(&run.highest) } else { run.reading.as_ref() }.filter(|_| run.reading.is_some());
    let value = |kind: &Kind| reading.and_then(|r| r.of(kind.column));
    let card_reading = |kind: Kind| CardReading {
        value: format!("{} {}", value(&kind).map_or("–".to_string(), |value| thousands(value, kind.decimals)), kind.unit).into(),
        label: if run.ended() { format!("Highest {}", highest_of(kind.title)) } else { kind.title.to_string() }.into(),
    };
    // Once the run has ended, a reading that it never had is left out. That happens to a measured clock in a run
    // that ended within a second of its test's beginning.
    let shown_of = |kind: &Kind| has_readings && (!run.ended() || value(kind).is_some());
    let card = shown.get_readings();
    set_rows(card.as_any().downcast_ref::<VecModel<CardReading>>().expect("the window's lists are VecModels"), readings(run).into_iter().filter(shown_of).map(card_reading).collect());

    // The variables that were set for the run, and what was set and does nothing.
    shown.set_modified(run.modified().into_iter().chain(run.not_variables.iter().cloned()).collect::<Vec<_>>().join("\n").into());

    // The run file says why there are no readings.
    let mut notes = Vec::new();
    if run.no_sensors.is_some() {
        notes.push(NO_SENSORS.to_string());
    }
    notes.extend(run.not_saved.as_deref().map(|folder| not_saved(&folder_name(Path::new(folder)))));
    shown.set_notes(notes.join("\n").into());

    // The result, or the error that is about to end the run.
    let result = run.outcome.as_ref().or(run.error.as_ref());
    shown.set_headline(result.map(Outcome::headline).unwrap_or_default().into());
    shown.set_headline_is_error(matches!(result, Some(Outcome::Error { .. } | Outcome::Counted { .. })));
    let mut details = match result {
        // The loads are listed above with their times, and with the wrong data that each one counted before an error.
        Some(Outcome::NoErrors(_) | Outcome::Error { .. }) | None => Vec::new(),
        // So is a load that was left out.
        Some(Outcome::Counted { loads, finished, .. }) => Outcome::Counted { loads: loads.clone(), left_out: Vec::new(), finished: *finished }.details(),
        Some(outcome) => outcome.details(),
    };
    // The run file has the full text of what Windows logged.
    if !run.windows_events.is_empty() {
        details.push(WINDOWS_LOGGED.to_string());
    }
    shown.set_details(details.join("\n").into());
    shown.set_saved_to(match &run.path {
        Some(path) if run.not_saved.is_none() => format!("{} to {}", if run.ended() { "Saved" } else { "Saving" }, end_of(path, 2)),
        _ => String::new(),
    }.into());
    // The line for the file has its space from the start, so that the chart doesn't move when the engine names it.
    shown.set_saved_to_room(!run.ended() && run.not_saved.is_none());
}

/// The window's line for the run file has room for this many characters of the folder's name.
const FOLDER_CHARS: usize = 40;

/// The last `parts` parts of a path: `runs\run_20261221_140533_sys.jsonl`. Only these are shown for a run
/// file, since the folders above can contain the user's name and screenshots are shared. A long name of a folder before
/// the last part is cut.
fn end_of(path: &Path, parts: usize) -> String {
    let names: Vec<Component> = path.components().filter(|part| matches!(part, Component::Normal(_))).collect();
    // A path like `D:\` has no named parts.
    if names.is_empty() {
        return path.display().to_string();
    }
    let short = |part: &Component| {
        let name = part.as_os_str().to_string_lossy();
        if name.chars().count() > FOLDER_CHARS { name.chars().take(FOLDER_CHARS - 1).chain(['…']).collect() } else { name.into_owned() }
    };
    let (last, before) = names.split_last().expect("there is a part");
    let folders = &before[before.len().saturating_sub(parts - 1)..];
    folders.iter().map(short).collect::<PathBuf>().join(last).display().to_string()
}

/// A folder as part of a sentence: `the "runs" folder`.
fn folder_name(folder: &Path) -> String {
    format!("the \"{}\" folder", end_of(folder, 1))
}

/// A reading's name after "Highest": in lower case, except for abbreviations. "XBAR clock", "video clock".
fn highest_of(title: &str) -> String {
    let (first, rest) = title.split_once(' ').unwrap_or((title, ""));
    let first = if first.len() > 1 && first.chars().all(char::is_uppercase) { first.to_string() } else { first.to_lowercase() };
    if rest.is_empty() { first } else { format!("{first} {rest}") }
}

fn load_line(run: &Run, row: &LoadRow, tested_secs: f64, started: bool) -> LoadLine {
    let speed = row.speed.map(|speed| format!("{} {}", thousands(speed, row.load.speed_decimals()), row.load.speed_unit())).unwrap_or_default();
    let state = match &row.state {
        _ if !started => String::new(),
        LoadState::Waiting => "waiting".to_string(),
        LoadState::Starting if row.restarts > 0 => "starting again".to_string(),
        LoadState::Preparing | LoadState::Starting => "starting".to_string(),
        LoadState::Running => "running".to_string(),
        // Once the run has ended, in the same words as in a terminal: "didn't run: why" or "12:30, then stopped:
        // why".
        LoadState::LeftOut(reason) if run.ended() => {
            let time = LoadTime { load: row.load, tested_secs: row.tested_secs, left_out: Some(*reason) };
            if row.errors > 0 { time.ran_until() } else { time.words() }
        }
        LoadState::LeftOut(reason) => format!("isn't running{}", reason.after_colon()),
        LoadState::Error => "error".to_string(),
        // The run ended before the test began. The load may have been running by then, but it hasn't tested anything.
        LoadState::Stopped if row.tested_secs == 0.0 && row.errors == 0 => "didn't run".to_string(),
        LoadState::Stopped => "stopped".to_string(),
    };
    // Wrong data is mentioned in every state, except where it is the error that ended the test: then it is the
    // result.
    let is_the_result = row.state == LoadState::Error && matches!(run.outcome.as_ref().or(run.error.as_ref()), Some(Outcome::Error { kind: ErrorKind::WrongData, .. }));
    let state = if started && row.errors > 0 && !is_the_result { format!("{state}, wrong data {}", times(row.errors)) } else { state };
    LoadLine {
        name: row.load.name().into(),
        state: state.into(),
        active: row.state == LoadState::Running,
        error: row.state == LoadState::Error || row.errors > 0,
        speed: speed.into(),
        time: load_clock(run, row, tested_secs),
    }
}

/// Replaces the model's rows, touching only those that differ.
pub fn set_rows<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    while model.row_count() > rows.len() {
        model.remove(model.row_count() - 1);
    }
    for (i, row) in rows.into_iter().enumerate() {
        match model.row_data(i) {
            Some(old) if old == row => {}
            Some(_) => model.set_row_data(i, row),
            None => model.push(row),
        }
    }
}

/// Gives the window's lists models that `set_rows` can change.
pub fn prepare(ui: &AppWindow) {
    ui.global::<Shown>().set_loads(ModelRc::from(Rc::new(VecModel::<LoadLine>::default())));
    ui.global::<Shown>().set_readings(ModelRc::from(Rc::new(VecModel::<CardReading>::default())));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A test of the XBAR and SYS loads that began 8 seconds into its run.
    fn a_test() -> Run {
        let mut run = Run::default();
        for line in [
            r#"{"t": 0.0, "type": "run_start", "test": "combined", "loads": ["xbar", "sys"]}"#,
            r#"{"t": 0.0, "type": "test_start", "loads": ["xbar", "sys"]}"#,
            r#"{"t": 7.0, "type": "load_ready", "load": "xbar", "info": ""}"#,
            r#"{"t": 8.0, "type": "load_ready", "load": "sys", "info": ""}"#,
        ] {
            run.take_line(line);
        }
        run
    }

    fn reading_at(run: &mut Run, t: f64) {
        run.take_line(&format!(r#"{{"t": {t}, "type": "sample", "core": 2800}}"#));
    }

    #[test]
    fn a_path_is_named_without_the_folders_above() {
        let runs = Path::new("home").join("someone").join("Downloads").join("runs");
        assert_eq!(end_of(&runs.join("run_1.jsonl"), 2), Path::new("runs").join("run_1.jsonl").display().to_string());
        assert_eq!(folder_name(&runs), r#"the "runs" folder"#);
        // A long folder name is cut, so that the file's name has room in the window.
        let long = "a folder with a name that is longer than the window has room for";
        assert_eq!(end_of(&Path::new(long).join("run_1.jsonl"), 2), Path::new("a folder with a name that is longer tha…").join("run_1.jsonl").display().to_string());
        assert_eq!(folder_name(Path::new(long)), format!("the \"{long}\" folder"));
        // Already short enough.
        assert_eq!(end_of(Path::new("run_1.jsonl"), 2), "run_1.jsonl");
        assert_eq!(folder_name(Path::new("/")), r#"the "/" folder"#);
        if cfg!(windows) {
            assert_eq!(end_of(Path::new(r"C:\Users\someone\Mogaki\runs\run_1.jsonl"), 2), r"runs\run_1.jsonl");
            assert_eq!(end_of(Path::new(r"D:\run_1.jsonl"), 2), "run_1.jsonl");
            assert_eq!(folder_name(Path::new(r"D:\")), r#"the "D:\" folder"#);
        }
    }

    #[test]
    fn a_run_shows_the_clocks_its_test_is_of_then_power_and_temperature() {
        let titles = |run: &Run| readings(run).iter().map(|kind| kind.title).collect::<Vec<_>>();
        // Where the XBAR and SYS clocks are measured.
        let of = |test: Test| titles(&Run::of(&test).measuring(&Clock::ALL));
        assert_eq!(of(Test::combined()), ["XBAR clock", "SYS clock", "Video clock", "Power", "Temperature"]);
        assert_eq!(of(Test::xbar()), ["XBAR clock", "Power", "Temperature"]);
        assert_eq!(of(Test::sys()), ["SYS clock", "Power", "Temperature"]);
        assert_eq!(of(Test::video()), ["Video clock", "Power", "Temperature"]);
        assert_eq!(of(Test::core()), ["Core clock", "Power", "Temperature"]);
        // Where none or only one of them is.
        let of = |test: Test| titles(&Run::of(&test));
        assert_eq!(of(Test::combined()), ["Video clock", "Power", "Temperature"]);
        assert_eq!(of(Test::xbar()), ["Power", "Temperature"]);
        assert_eq!(of(Test::sys()), ["Power", "Temperature"]);
        assert_eq!(titles(&Run::of(&Test::combined()).measuring(&[Clock::Sys])), ["SYS clock", "Video clock", "Power", "Temperature"]);
        assert_eq!(["XBAR clock", "SYS clock", "Video clock", "Core clock", "Power", "Temperature"].map(highest_of), ["XBAR clock", "SYS clock", "video clock", "core clock", "power", "temperature"]);
        // The Video load is left out before the test: Combined has no clock to show.
        let mut run = Run::of(&Test::combined());
        for line in [
            r#"{"t": 0.0, "type": "test_start", "loads": ["xbar", "sys", "video"]}"#,
            r#"{"t": 0.1, "type": "load_left_out", "load": "video", "reason": "not_answering"}"#,
        ] {
            run.take_line(line);
        }
        assert_eq!(titles(&run), ["Power", "Temperature"]);
        // Left out after it had run for a while: its clock stays, like its speed in the chart.
        let mut run = Run::of(&Test::combined());
        for line in [
            r#"{"t": 0.0, "type": "test_start", "loads": ["xbar", "sys", "video"]}"#,
            r#"{"t": 1.0, "type": "load_ready", "load": "xbar", "info": ""}"#,
            r#"{"t": 1.0, "type": "load_ready", "load": "sys", "info": ""}"#,
            r#"{"t": 1.0, "type": "load_ready", "load": "video", "info": ""}"#,
            r#"{"t": 1.5, "type": "sample", "video": 2700, "video_fps": 170.0}"#,
            r#"{"t": 2.0, "type": "sample", "video": 2700, "video_fps": 170.0}"#,
            r#"{"t": 2.1, "type": "load_left_out", "load": "video", "reason": "not_answering"}"#,
        ] {
            run.take_line(line);
        }
        assert!(matches!(run.loads[2].state, LoadState::LeftOut(_)) && run.loads[2].tested_secs > 0.0, "{:?}", run.loads[2]);
        assert_eq!(titles(&run), ["Video clock", "Power", "Temperature"]);
    }

    #[test]
    fn a_running_clock_counts_a_second_once_it_is_over() {
        let mut run = a_test();
        reading_at(&mut run, 12.0);
        assert_eq!([3.0, 3.6, 3.999, 4.0].map(|secs| test_clock(&run, &[secs, secs]).to_string()), ["0:03", "0:03", "0:03", "0:04"]);
        run.closed();
        assert_eq!(test_clock(&run, &[3.6, 3.6]), "0:04", "to the nearest second, as the result says it");
    }

    #[test]
    fn a_load_s_row_has_the_wrong_data_that_it_reported() {
        let mut run = a_test();
        reading_at(&mut run, 12.0);
        let state = |run: &Run, row: usize| load_line(run, &run.loads[row], 4.0, true).state.to_string();
        let red = |run: &Run| [0, 1].map(|row| load_line(run, &run.loads[row], 4.0, true).error);
        assert_eq!(red(&run), [false, false]);
        for line in [r#"{"t": 12.1, "type": "counted", "load": "sys", "what": ""}"#, r#"{"t": 12.2, "type": "counted", "load": "sys", "what": ""}"#] {
            run.take_line(line);
        }
        assert_eq!((state(&run, 0), state(&run, 1)), ("running".to_string(), "running, wrong data 2 times".to_string()));
        assert_eq!(red(&run), [false, true], "red from its first wrong data on, though the test goes on");
        run.take_line(r#"{"t": 12.3, "type": "load_left_out", "load": "sys", "reason": "out_of_memory", "detail": ""}"#);
        assert_eq!(state(&run, 1), "isn't running: out of memory, wrong data 2 times");
        run.closed();
        assert_eq!(state(&run, 1), "0:04, then stopped: out of memory, wrong data 2 times");
        assert_eq!(red(&run), [false, true]);
        // Wrong data that ended the test is the result, and isn't mentioned in the row.
        let mut run = a_test();
        run.take_line(r#"{"t": 9.0, "type": "error", "load": "sys", "what": ""}"#);
        run.take_line(r#"{"t": 9.0, "type": "test_error", "load": "sys", "kind": "wrong_data", "during": "the test", "after_secs": 1.0, "detail": ""}"#);
        assert_eq!(state(&run, 1), "error");
    }

    /// The steps at which a text changed.
    fn changes(texts: &[String]) -> Vec<usize> {
        (1..texts.len()).filter(|&i| texts[i] != texts[i - 1]).collect()
    }

    fn near(secs: &[f64], wanted: &[f64]) -> bool {
        secs.len() == wanted.len() && secs.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 1e-9)
    }

    #[test]
    fn the_clocks_change_their_second_evenly_between_readings_that_do_not_come_evenly() {
        // Readings 0.29 s apart. The screen is updated thirty times a second, to a moment half a second behind the
        // engine.
        let (mut run, mut tested) = (a_test(), Tested::default());
        let (mut next, mut engines, mut screens, mut rows) = (8.2, Vec::new(), Vec::new(), Vec::new());
        for step in 0..610 {
            // Half a step off, so that no step falls exactly on a change of second.
            let engine = 8.0 + (step as f64 + 0.5) / 30.0;
            while next <= engine {
                reading_at(&mut run, next);
                next += 0.29;
            }
            let secs = tested.at(&run, (engine - 0.5).max(8.0));
            // Never ahead of what the engine counted, and both loads at the same time.
            assert!(secs.iter().zip(&run.loads).all(|(shown, row)| *shown <= row.tested_secs), "step {step}: {secs:?}");
            assert!((secs[0] - secs[1]).abs() < 1e-9, "step {step}: {secs:?}");
            engines.push(clock(run.test_secs().unwrap()));
            screens.push(test_clock(&run, &secs).to_string());
            rows.push(load_clock(&run, &run.loads[1], secs[1]).to_string());
        }
        // The engine's count changes its second after three or four readings: 0.87 s or 1.16 s.
        let apart = |texts: &[String]| changes(texts).windows(2).map(|pair| pair[1] - pair[0]).collect::<Vec<usize>>();
        let engines_apart = apart(&engines);
        assert!(engines_apart.iter().any(|&steps| steps <= 27) && engines_apart.iter().any(|&steps| steps >= 34), "{engines_apart:?}");
        // The screen changes it once a second: every thirty steps, together with a load's row.
        assert!(apart(&screens).len() >= 18 && apart(&screens).iter().all(|&steps| steps == 30), "{:?}", apart(&screens));
        assert_eq!(screens, rows);
        // The engine's count is at 20.3 s here, and the screen half a second behind.
        assert_eq!((screens.last().unwrap().as_str(), engines.last().unwrap().as_str()), ("0:19", "0:20"));
    }

    #[test]
    fn the_clocks_show_the_engines_count_once_the_test_has_ended() {
        let (mut run, mut tested) = (a_test(), Tested::default());
        [8.2, 8.5, 8.8, 9.1, 9.4].into_iter().for_each(|t| reading_at(&mut run, t));
        // Running: half a second behind the latest reading, at which 1.4 s were counted.
        let secs = tested.at(&run, 8.9);
        assert!(near(&secs, &[0.9, 0.9]), "{secs:?}");
        // The engine goes quiet: the moment moves past the latest reading, and the clocks stop at it.
        assert!(near(&tested.at(&run, 11.0), &[1.4, 1.4]));
        // Stopped: the engine's count, at once. Readings after the test add nothing.
        let mut stopped = a_test();
        [8.2, 8.5, 8.8, 9.1, 9.4].into_iter().for_each(|t| reading_at(&mut stopped, t));
        stopped.take_line(r#"{"t": 9.5, "type": "test_end"}"#);
        reading_at(&mut stopped, 9.7);
        let mut tested = Tested::default();
        assert!(near(&tested.at(&stopped, 8.9), &[1.4, 1.4]));
        assert_eq!(tested.at(&stopped, 9.6), counted(&stopped));
        // A run that has ended, and a test that wasn't started: unchanged.
        stopped.take_line(r#"{"t": 10.0, "type": "run_end", "result": "no_errors", "tested_secs": {"xbar": 1.5, "sys": 1.5}}"#);
        assert_eq!((tested.at(&stopped, 9.0), counted(&stopped)), (vec![1.5, 1.5], vec![1.5, 1.5]));
        assert_eq!(counted(&Run::of(&Test::combined())), [0.0, 0.0, 0.0]);
    }

    #[test]
    fn a_clock_never_goes_back() {
        let (mut run, mut tested) = (a_test(), Tested::default());
        [8.3, 8.6, 8.9, 9.2].into_iter().for_each(|t| reading_at(&mut run, t));
        assert!((tested.at(&run, 8.8)[1] - 0.8).abs() < 1e-9);
        // SYS ends and is started again. Meanwhile it stays at the engine's count of 1.2 s.
        run.take_line(r#"{"t": 9.3, "type": "load_end", "load": "sys", "exit": ""}"#);
        run.take_line(r#"{"t": 9.3, "type": "load_start", "load": "sys"}"#);
        reading_at(&mut run, 9.5);
        assert!(near(&tested.at(&run, 8.9)[1..], &[1.2]));
        // Running again, it waits there until the moment has caught up.
        run.take_line(r#"{"t": 9.6, "type": "load_ready", "load": "sys", "info": ""}"#);
        reading_at(&mut run, 9.8);
        let (counted_to, mut last) = (run.loads[1].tested_secs, tested.at(&run, 8.9)[1]);
        assert!((counted_to - 1.5).abs() < 1e-9);
        for moment in [9.0, 9.2, 9.4, 9.6, 9.8] {
            let now = tested.at(&run, moment)[1];
            assert!(now >= last && now <= counted_to, "at {moment}: {now} after {last}, counted to {counted_to}");
            last = now;
        }
        assert_eq!(last, counted_to);
        // Before the test has begun there is no clock, and a load that hasn't run has no time.
        let mut early = Run::of(&Test::sys());
        early.take_line(r#"{"t": 0.0, "type": "test_start", "loads": ["sys"]}"#);
        reading_at(&mut early, 0.3);
        let secs = Tested::default().at(&early, 0.0);
        assert_eq!((test_clock(&early, &secs).as_str(), load_clock(&early, &early.loads[0], secs[0]).as_str()), ("", ""));
    }
}

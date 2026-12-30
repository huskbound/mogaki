//! The history page's list of runs: the runs in the runs folder, newest first, below the run that this window
//! started last.
//!
//! A separate thread reads the folder (`mogaki::history`), since a folder of long runs takes a while the first
//! time. It starts when the window opens. While the list is on the screen the folder is read again every two
//! seconds, but only the files that have changed, so runs from other windows and from terminals appear too.
//!
//! The run that this window started last isn't read from its file, since the window already has it. It is
//! first in the list until the next test is started here. After that it is read from its file like the others.

use crate::view::{doing, set_rows};
use crate::{AppWindow, ListedRun, Runs};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};
use mogaki::history::{Entry, Folder, State};
use mogaki::run::Run;
use mogaki::text::{clock, thousands, Outcome, MODIFIED_TEST};

/// How often the folder is read again while the list is on the screen.
const AGAIN: Duration = Duration::from_secs(2);

#[derive(Clone, PartialEq, Debug)]
pub enum Opens {
    /// The run that this window started last, running or ended.
    OwnRun,
    File(PathBuf),
    /// A run that is going on elsewhere, or a file that couldn't be read.
    Nothing,
}

/// What the thread has read.
enum Found {
    /// The next runs of the list, while the folder is read for the first time.
    More(Vec<Entry>),
    /// The whole folder, and whether it is there and couldn't be opened. Before the first run it isn't there.
    All(Vec<Entry>, bool),
}

pub struct List {
    /// Asks the thread to read the folder again.
    ask: Sender<()>,
    found: Receiver<Found>,
    /// The thread was asked and hasn't finished yet.
    reading: bool,
    asked: Instant,
    /// The whole folder was read at least once.
    read: bool,
    /// The folder is there and couldn't be opened when it was last read.
    closed: bool,
    entries: Vec<Entry>,
    /// What a click on each row opens.
    opens: Vec<Opens>,
    /// The name of each row's file. None for a run that isn't saved.
    names: Vec<Option<OsString>>,
    rows: Rc<VecModel<ListedRun>>,
}

impl List {
    pub fn new(ui: &AppWindow) -> List {
        let reads = mogaki::engine::runs_folder();
        let (ask, asks) = channel::<()>();
        let (finds, found) = channel();
        std::thread::spawn(move || {
            let mut listing = Folder::default();
            // How many runs were sent while the folder is read for the first time. After that only the whole list is,
            // since a part would make the list on the screen shorter.
            let mut sent = Some(0);
            // Until the window is gone.
            while asks.recv().is_ok() {
                // Several requests since the last reading are answered by one.
                while asks.try_recv().is_ok() {}
                let closed = std::fs::read_dir(&reads).is_err_and(|e| e.kind() != ErrorKind::NotFound);
                let all = listing.list(&reads, |so_far| {
                    if let Some(sent) = &mut sent {
                        let _ = finds.send(Found::More(so_far[*sent..].to_vec()));
                        *sent = so_far.len();
                    }
                });
                sent = None;
                if finds.send(Found::All(all, closed)).is_err() {
                    return;
                }
            }
        });
        let mut list = List { ask, found, reading: false, asked: Instant::now(), read: false, closed: false, entries: Vec::new(), opens: Vec::new(), names: Vec::new(), rows: Rc::default() };
        ui.global::<Runs>().set_all(ModelRc::from(list.rows.clone()));
        // Read as the window opens, so that the list is ready when it is first shown.
        list.read_again();
        list
    }

    /// Shows the list as it was last read, and has the folder read again.
    pub fn show(&mut self, ui: &AppWindow, own: Option<&Run>) {
        self.take_what_was_found();
        self.put(ui, own);
        self.read_again();
    }

    fn read_again(&mut self) {
        (self.reading, self.asked) = (true, Instant::now());
        let _ = self.ask.send(());
    }

    /// Shows what the thread has read, and has the folder read again when it is time. Called several times a second
    /// while the list is on the screen.
    pub fn keep_up(&mut self, ui: &AppWindow, own: Option<&Run>) {
        if self.take_what_was_found() {
            self.put(ui, own);
        }
        if !self.reading && self.asked.elapsed() >= AGAIN {
            self.read_again();
        }
    }

    /// Takes what the thread has read. True if there was anything.
    fn take_what_was_found(&mut self) -> bool {
        let mut news = false;
        for found in self.found.try_iter() {
            news = true;
            match found {
                Found::More(entries) => self.entries.extend(entries),
                Found::All(entries, closed) => {
                    self.entries = entries;
                    (self.read, self.closed, self.reading) = (true, closed, false);
                }
            }
        }
        news
    }

    fn put(&mut self, ui: &AppWindow, own: Option<&Run>) {
        let runs = ui.global::<Runs>();
        let at = runs.get_at().max(0) as usize;
        // At the top the mark goes along with its run only while the list has the keyboard. Otherwise Tab leads to the
        // newest run.
        let marked = self.names.get(at).cloned().flatten().filter(|_| at > 0 || runs.get_keyed());
        let mut rows = Vec::with_capacity(self.entries.len() + 1);
        self.opens.clear();
        self.names.clear();
        if let Some(run) = own {
            rows.push(own_row(run, doing(ui, run)));
            self.opens.push(Opens::OwnRun);
        }
        // This window's run is in the folder too, if it is saved.
        let own_file = own.and_then(|run| run.path.as_ref()).and_then(|path| path.file_name());
        if own.is_some() {
            self.names.push(own_file.map(OsString::from));
        }
        for entry in self.entries.iter().filter(|entry| own_file.is_none() || entry.path.file_name() != own_file) {
            rows.push(row(entry));
            self.names.push(entry.path.file_name().map(OsString::from));
            self.opens.push(if matches!(entry.state, State::Ended(_)) { Opens::File(entry.path.clone()) } else { Opens::Nothing });
        }
        set_rows(&self.rows, rows);
        let goes_to = marked.and_then(|name| self.names.iter().position(|other| other.as_ref() == Some(&name))).unwrap_or(at);
        runs.set_at(goes_to.min(self.names.len().saturating_sub(1)) as i32);
        // A part of the folder already counts as a list. The number of runs is shown once all of it is read.
        runs.set_read(self.read || !self.entries.is_empty() || own.is_some());
        runs.set_closed(self.closed);
        let n = self.entries.len();
        runs.set_count(if self.read && n > 0 { format!("{} {} in history", thousands(n as f64, 0), if n == 1 { "run" } else { "runs" }) } else { String::new() }.into());
    }

    /// Updates the row of this window's run while the list is on the screen.
    pub fn own_run_changed(&mut self, ui: &AppWindow, run: &Run) {
        if self.opens.first() == Some(&Opens::OwnRun) {
            let row = own_row(run, doing(ui, run));
            if self.rows.row_data(0).as_ref() != Some(&row) {
                self.rows.set_row_data(0, row);
            }
        } else {
            self.put(ui, Some(run));
        }
    }

    pub fn opens(&self, row: usize) -> Opens {
        self.opens.get(row).cloned().unwrap_or(Opens::Nothing)
    }
}

fn row(entry: &Entry) -> ListedRun {
    let (result, error, running, opens) = match &entry.state {
        State::Ended(outcome) => (outcome.in_a_list(), matches!(outcome, Outcome::Error { .. } | Outcome::Counted { .. }), false, true),
        State::Running => ("Running elsewhere".to_string(), false, true, false),
        // The reason isn't shown, since it is a message of the system.
        State::Unreadable(_) => ("Couldn't be read".to_string(), false, false, false),
    };
    let highest = entry.highest_clock();
    ListedRun {
        // To the minute. The run's own page has the seconds.
        started: entry.started.get(..16).unwrap_or(&entry.started).into(),
        test: entry.test.as_str().into(),
        tested: entry.tested_secs.map(clock).unwrap_or_default().into(),
        result: result.into(),
        // The row has no room for the variables' names. The run's page has them.
        modified: if entry.variables.is_empty() { "" } else { MODIFIED_TEST }.into(),
        error,
        running,
        opens,
        clock: highest.map(|(_, mhz)| format!("{} MHz", thousands(mhz, 0))).unwrap_or_default().into(),
        clock_of: highest.map(|(load, _)| load.name()).unwrap_or_default().into(),
    }
}

/// The row of this window's run. While it runs, the result column says what it is doing.
fn own_row(run: &Run, doing: String) -> ListedRun {
    let mut row = row(&Entry::of(run));
    if !run.ended() {
        (row.result, row.running, row.opens) = (doing.into(), true, true);
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use mogaki::test::Load;
    use mogaki::text::LoadTime;

    fn entry(state: State) -> Entry {
        Entry { path: PathBuf::from("runs/run_20260131_123456_combined.jsonl"), started: "2026-01-31 12:34:56".to_string(), test: "Combined".to_string(), tested_secs: Some(3723.0), state, finished: true, loads: Load::ALL[..3].iter().map(|&load| LoadTime { load, tested_secs: 3723.0, left_out: None }).collect(), highest_mhz: [Some(2700.0), Some(2800.0), Some(2600.0), Some(2900.0)], variables: Vec::new() }
    }

    #[test]
    fn a_row_says_when_what_how_long_and_how_it_ended() {
        let error = Outcome::Error { load: Load::Video, kind: mogaki::text::ErrorKind::DriverError, detail: "error 8".to_string(), during: mogaki::text::THE_TEST.to_string(), after_secs: 3723.0, counted: Vec::new() };
        let found = row(&entry(State::Ended(error)));
        // The start is to the minute, and the result is without the time, which has a column of its own.
        assert_eq!((found.started.as_str(), found.test.as_str(), found.tested.as_str()), ("2026-01-31 12:34", "Combined", "1:02:03"));
        assert_eq!((found.result.as_str(), found.clock.as_str(), found.clock_of.as_str()), ("Error in Video: driver error", "2,600 MHz", "Video"));
        assert!(found.error && found.opens && !found.running);
        let clean = row(&entry(State::Ended(Outcome::NoErrors(vec![LoadTime { load: Load::Xbar, tested_secs: 3723.0, left_out: None }]))));
        assert_eq!((clean.result.as_str(), clean.error, clean.opens), ("No Errors Found", false, true));
        assert_eq!((clean.clock.as_str(), clean.clock_of.as_str()), ("2,800 MHz", "SYS"));
        // A run that didn't finish isn't an error that the test found. It opens like any other.
        let unfinished = row(&entry(State::Ended(Outcome::Unfinished { test_secs: Some(3724.0) })));
        assert_eq!((unfinished.result.as_str(), unfinished.error, unfinished.opens, unfinished.running), ("Didn't finish", false, true, false));
    }

    #[test]
    fn a_run_that_variables_were_set_for_is_marked_as_a_modified_test() {
        // Names from the table, since no other source file may have one as text (tests/variables.rs).
        let (fake, clocks) = (mogaki::variables::FAKE.name, mogaki::variables::CLOCKS.name);
        let mut pretend = entry(State::Ended(Outcome::NoErrors(vec![LoadTime { load: Load::Xbar, tested_secs: 3723.0, left_out: None }])));
        pretend.variables = vec![(fake.to_string(), "xbar=".to_string()), (clocks.to_string(), "fake".to_string())];
        let found = row(&pretend);
        assert_eq!((found.result.as_str(), found.modified.as_str()), ("No Errors Found", "Modified test"));
        assert_eq!(row(&entry(State::Ended(Outcome::Unfinished { test_secs: None }))).modified.as_str(), "");
        // Also while it runs in this window.
        let mut run = Run::default();
        let variables: serde_json::Map<String, serde_json::Value> = [(fake.to_string(), json!("xbar="))].into_iter().collect();
        run.take(&json!({"t": 0.0, "type": "run_start", "test": "xbar", "started": "2026-01-31 12:34:56", "loads": ["xbar"], "variables": variables}));
        let own = own_row(&run, run.status());
        assert_eq!((own.result.as_str(), own.modified.as_str()), ("Starting ...", "Modified test"));
    }

    #[test]
    fn a_run_in_another_window_and_a_file_that_cannot_be_read_open_nothing() {
        let elsewhere = row(&Entry::named(&PathBuf::from("runs/run_20260131_123456_core.jsonl"), State::Running));
        assert_eq!((elsewhere.started.as_str(), elsewhere.test.as_str(), elsewhere.tested.as_str(), elsewhere.clock.as_str(), elsewhere.clock_of.as_str()), ("2026-01-31 12:34", "Core", "", "", ""));
        assert_eq!((elsewhere.result.as_str(), elsewhere.running, elsewhere.opens), ("Running elsewhere", true, false));
        let unreadable = row(&entry(State::Unreadable("access denied".to_string())));
        assert_eq!((unreadable.result.as_str(), unreadable.running, unreadable.opens, unreadable.error), ("Couldn't be read", false, false, false));
    }

    #[test]
    fn this_windows_run_says_what_it_is_doing_until_it_has_ended() {
        let mut run = Run::default();
        for line in [
            json!({"type": "run_file", "path": "runs/run_20260131_123456_xbar.jsonl"}),
            json!({"t": 0.0, "type": "run_start", "test": "xbar", "started": "2026-01-31 12:34:56", "loads": ["xbar"]}),
        ] {
            run.take(&line);
        }
        let starting = own_row(&run, run.status());
        assert_eq!((starting.started.as_str(), starting.test.as_str(), starting.tested.as_str(), starting.result.as_str()), ("2026-01-31 12:34", "XBAR", "", "Starting ..."));
        assert!(starting.running && starting.opens && !starting.error);
        for line in [
            json!({"t": 0.0, "type": "test_start", "loads": ["xbar"]}),
            json!({"t": 1.0, "type": "load_ready", "load": "xbar", "info": ""}),
            json!({"t": 1.2, "type": "sample", "temp": 50, "core": 2800, "video": 2600, "xbar_mhz": 2710.0, "xbar_gbs": 4000.0}),
            json!({"t": 9.2, "type": "sample", "temp": 50, "core": 2850, "video": 2600, "xbar_mhz": 2710.0, "xbar_gbs": 4000.0}),
        ] {
            run.take(&line);
        }
        let going = own_row(&run, run.status());
        assert_eq!((going.tested.as_str(), going.result.as_str(), going.clock.as_str(), going.clock_of.as_str(), going.running, going.opens), ("0:08", "Running XBAR", "2,710 MHz", "XBAR", true, true));
        run.take(&json!({"t": 9.5, "type": "run_end", "result": "no_errors", "tested_secs": {"xbar": 8.0}, "left_out": []}));
        let ended = own_row(&run, run.status());
        assert_eq!((ended.tested.as_str(), ended.result.as_str(), ended.running, ended.opens), ("0:08", "No Errors Found", false, true));
    }

    #[test]
    fn the_mark_of_the_arrow_keys_stays_on_its_run() {
        let window = crate::drawn::Drawn::whole();
        let (ui, runs) = (&window.ui, window.ui.global::<Runs>());
        let (ask, _asks) = channel();
        let (_finds, found) = channel();
        let mut list = List { ask, found, reading: false, asked: Instant::now(), read: true, closed: false, entries: Vec::new(), opens: Vec::new(), names: Vec::new(), rows: Rc::default() };
        runs.set_all(ModelRc::from(list.rows.clone()));
        let run_of = |minute: u32| Entry::named(&PathBuf::from(format!("runs/run_20260131_12{minute:02}00_core.jsonl")), State::Ended(Outcome::Unfinished { test_secs: None }));
        let marked = || runs.get_all().row_data(runs.get_at() as usize).map(|row| row.started.to_string());
        list.entries = [30, 20, 10].map(run_of).to_vec();
        list.put(ui, None);
        runs.set_at(1);
        assert_eq!(marked().as_deref(), Some("2026-01-31 12:20"));
        // A run from elsewhere comes above it, and the oldest one is deleted.
        list.entries = [40, 30, 20].map(run_of).to_vec();
        list.put(ui, None);
        assert_eq!(marked().as_deref(), Some("2026-01-31 12:20"));
        // This window starts a test. Its run is listed first.
        let mut own = Run::default();
        own.take(&json!({"type": "run_file", "path": "runs/run_20260131_125000_xbar.jsonl"}));
        own.take(&json!({"t": 0.0, "type": "run_start", "test": "xbar", "started": "2026-01-31 12:50:00", "loads": ["xbar"]}));
        list.put(ui, Some(&own));
        assert_eq!(marked().as_deref(), Some("2026-01-31 12:20"));
        // The marked run is deleted: the mark is on a run all the same.
        list.entries = vec![run_of(40)];
        list.put(ui, Some(&own));
        assert_eq!(marked().as_deref(), Some("2026-01-31 12:40"));
        // At the top the mark goes along only if the list has the keyboard. Otherwise Tab leads to the newest run.
        runs.set_at(0);
        for keyed in [false, true] {
            runs.set_keyed(keyed);
            list.entries = vec![run_of(40)];
            list.put(ui, None);
            runs.set_at(0);
            list.entries = [45, 40].map(run_of).to_vec();
            list.put(ui, None);
            assert_eq!(marked().as_deref(), Some(if keyed { "2026-01-31 12:40" } else { "2026-01-31 12:45" }));
        }
    }
}

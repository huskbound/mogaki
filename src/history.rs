//! The runs folder as a list: what each run file says about its run, in one line.
//!
//! A run file without an end belongs to a run that didn't finish, unless a program is writing it right now
//! (`os::being_written`): then the run is going on, in another window or in a terminal.
//!
//! The folder is listed repeatedly while its list is on the screen, so a file is read only when it has changed
//! (`Folder`), and several are read at a time. A megabyte is about half an hour of a run.

use crate::os;
use crate::run::{Column, Run};
use crate::test::{Load, Test};
use crate::text::{LoadTime, Outcome};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::time::SystemTime;

/// How many files are read at a time. For short files most of the time is spent waiting for the disk or network.
const AT_A_TIME: usize = 4;

/// Where a run stands, according to its file.
#[derive(Clone, PartialEq, Debug)]
pub enum State {
    /// It ended this way. `Outcome::Unfinished`: the file has no end and nobody is writing it.
    Ended(Outcome),
    /// The run is going on: a program is writing the file.
    Running,
    /// The file couldn't be read, and why.
    Unreadable(String),
}

/// One run of the list.
#[derive(Clone, PartialEq, Debug)]
pub struct Entry {
    pub path: PathBuf,
    /// When it started, in local time: "2026-01-31 12:34:56". From the file's name if the file doesn't say.
    pub started: String,
    /// The test's title. Its name as the file has it, if this version of the program has no such test.
    pub test: String,
    /// Seconds the test ran. None if it never began, or if the file wasn't read.
    pub tested_secs: Option<f64>,
    pub state: State,
    /// Whether the run file has its end. A run that was cut off can have a result too: what it had found until then.
    pub finished: bool,
    /// Its loads: how long each ran, and why one was left out. Empty if the file wasn't read.
    pub loads: Vec<LoadTime>,
    /// The highest that each load's clock was during the run, in MHz, by `Load::index`. Every clock that was read is
    /// here, also those of loads that aren't in the test. None without readings.
    pub highest_mhz: [Option<f64>; Load::ALL.len()],
    /// The variables that were set for the run, each with its value. Empty if the file wasn't read.
    pub variables: Vec<(String, String)>,
}

impl Entry {
    /// The entry of a run that has been read. One without an outcome is going on.
    pub fn of(run: &Run) -> Entry {
        let path = run.path.clone().unwrap_or_default();
        let named = Entry::named(&path, State::Running);
        let test = if run.test.is_empty() { named.test } else { run.test.clone() };
        Entry {
            path,
            started: if run.started.is_empty() { named.started } else { run.started.clone() },
            test: Test::named(&test).map_or(test, |test| test.title.to_string()),
            tested_secs: run.test_secs(),
            state: run.outcome.clone().map_or(State::Running, State::Ended),
            finished: run.finished,
            loads: run.load_times(),
            highest_mhz: Load::ALL.map(|load| run.highest.of(Column::clock_of(load))),
            variables: run.variables.clone(),
        }
    }

    /// What the file's name says (`from_name`). For a file that isn't read.
    pub fn named(path: &Path, state: State) -> Entry {
        let (started, test) = from_name(path).unwrap_or_default();
        let test = Test::named(&test).map_or(test, |test| test.title.to_string());
        Entry { path: path.to_path_buf(), started, test, tested_secs: None, state, finished: false, loads: Vec::new(), highest_mhz: Default::default(), variables: Vec::new() }
    }

    /// The entry of a file, and whether it stays the same until the file changes. A file that another program has
    /// locked, or that this user may not read, may become readable later without changing.
    fn read(path: &Path) -> (Entry, bool) {
        match Run::from_file(path) {
            Ok(run) => (Entry::of(&run), true),
            Err(e) => (Entry::named(path, State::Unreadable(e.to_string())), e.kind() == std::io::ErrorKind::InvalidData),
        }
    }

    /// The entry of a run file as it is now. The file of a run that is going on isn't read.
    pub fn of_file(path: &Path) -> Entry {
        if os::being_written(path) { Entry::named(path, State::Running) } else { Entry::read(path).0 }
    }

    /// "Modified test: ..." with the names of the variables that were set for the run. None without any.
    pub fn modified(&self) -> Option<String> {
        crate::text::modified_test(&self.variables.iter().map(|(name, _)| name).collect::<Vec<_>>())
    }

    /// The test's name as on the command line. A test that this version doesn't have keeps the name its file has.
    pub fn test_name(&self) -> &str {
        Test::all().iter().find(|test| test.title == self.test).map_or(self.test.as_str(), |test| test.name)
    }

    /// The highest clock of the run, in MHz, and the load that tests it. Only the clocks of the run's loads count,
    /// without a load that was left out before it ran. If the run found errors, only the loads with errors count.
    /// None if none of these clocks was read.
    pub fn highest_clock(&self) -> Option<(Load, f64)> {
        let counts = |load: &&LoadTime| match &self.state {
            State::Ended(Outcome::Error { load: failed, .. }) => load.load == *failed,
            State::Ended(Outcome::Counted { loads, .. }) => loads.iter().any(|counted| counted.load == load.load),
            _ => load.left_out.is_none() || load.tested_secs > 0.0,
        };
        self.loads.iter().filter(counts).filter_map(|load| Some((load.load, self.highest_mhz[load.load.index()]?))).max_by(|a, b| a.1.total_cmp(&b.1))
    }

    fn did_not_finish(&self) -> bool {
        matches!(self.state, State::Ended(_)) && !self.finished
    }
}

/// The name of a run's file: `run_20260131_123456_combined.jsonl`. Another run of that test that started in the
/// same second has a number: `run_20260131_123456_combined_2.jsonl`.
pub fn file_name(now: &os::LocalTime, test: &str, nth: u32) -> String {
    let number = if nth > 1 { format!("_{nth}") } else { String::new() };
    format!("run_{}_{test}{number}.jsonl", now.in_a_name())
}

/// When a run started and which test it was, by its file's name. None for a file that isn't named as a run's.
fn from_name(path: &Path) -> Option<(String, String)> {
    let name = path.file_name()?.to_str()?.strip_prefix("run_")?.strip_suffix(".jsonl")?;
    let mut parts = name.splitn(3, '_');
    let (date, time, test) = (parts.next()?, parts.next()?, parts.next()?);
    let digits = |text: &str, n: usize| text.len() == n && text.bytes().all(|b| b.is_ascii_digit());
    if !digits(date, 8) || !digits(time, 6) {
        return None;
    }
    let test = test.rsplit_once('_').filter(|(_, number)| digits(number, number.len())).map_or(test, |(test, _)| test);
    Some((format!("{}-{}-{} {}:{}:{}", &date[..4], &date[4..6], &date[6..], &time[..2], &time[2..4], &time[4..]), test.to_string()))
}

/// The run files of a folder, newest first. Their names begin with the date and time of the run's start. Files
/// with other names are left out.
pub fn run_files(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut files: Vec<PathBuf> = entries.filter_map(|entry| Some(entry.ok()?.path())).filter(|path| from_name(path).is_some()).collect();
    files.sort_by(|a, b| b.cmp(a));
    files
}

/// A runs folder that is listed more than once. A file is read again only if its size or its time of change has
/// changed since the last listing.
#[derive(Default)]
pub struct Folder {
    read: HashMap<PathBuf, (Stamp, Entry)>,
    /// How many times a file was read, over all listings.
    pub files_read: usize,
}

type Stamp = (u64, Option<SystemTime>);

/// The entry of one file, given what it was when it was last read. If it had to be read now, its stamp comes with
/// it: `Some(None)` if the file has none, or if it has to be read again next time.
fn one(path: &Path, as_read: Option<&(Stamp, Entry)>) -> (Entry, Option<Option<Stamp>>) {
    let stamp: Option<Stamp> = std::fs::metadata(path).ok().map(|meta| (meta.len(), meta.modified().ok()));
    match as_read.filter(|(as_read, _)| Some(*as_read) == stamp).map(|(_, entry)| entry) {
        // A run that has its end doesn't change.
        Some(entry) if !entry.did_not_finish() => (entry.clone(), None),
        // The file of a run that is going on isn't read.
        _ if os::being_written(path) => (Entry::named(path, State::Running), None),
        Some(entry) => (entry.clone(), None),
        None => {
            let (entry, stays) = Entry::read(path);
            (entry, Some(stamp.filter(|_| stays)))
        }
    }
}

impl Folder {
    /// The runs of the folder, newest first. `so_far` gets the list after every file that had to be read, since
    /// reading a folder of long runs for the first time takes a while.
    pub fn list(&mut self, folder: &Path, mut so_far: impl FnMut(&[Entry])) -> Vec<Entry> {
        let files = run_files(folder);
        let mut entries = Vec::with_capacity(files.len());
        let next = AtomicUsize::new(0);
        let mut news = Vec::new();
        std::thread::scope(|scope| {
            let (sender, listed) = channel();
            for _ in 0..AT_A_TIME.min(files.len()) {
                let (sender, files, next, read) = (sender.clone(), &files, &next, &self.read);
                scope.spawn(move || {
                    while let Some((nth, path)) = Some(next.fetch_add(1, Ordering::Relaxed)).and_then(|nth| Some((nth, files.get(nth)?))) {
                        let _ = sender.send((nth, one(path, read.get(path))));
                    }
                });
            }
            drop(sender);
            // They arrive in any order, and wait here until all those before them have come.
            let mut waiting = HashMap::new();
            for (nth, found) in listed {
                waiting.insert(nth, found);
                while let Some((entry, stamp)) = waiting.remove(&entries.len()) {
                    entries.push(entry);
                    if let Some(stamp) = stamp {
                        news.push((entries.len() - 1, stamp));
                        so_far(&entries);
                    }
                }
            }
        });
        self.files_read += news.len();
        for (nth, stamp) in news {
            // Without a stamp it is read again next time.
            if let Some(stamp) = stamp {
                self.read.insert(files[nth].clone(), (stamp, entries[nth].clone()));
            }
        }
        self.read.retain(|path, _| files.binary_search_by(|file| path.cmp(file)).is_ok());
        entries
    }
}

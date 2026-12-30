//! A test that the GUI started: the engine in its own process, and the run as read from its lines.
//!
//! The engine is this same program, started as `<test> --lines` with the runs folder of this window, and with
//! `--keep-going` if the test shouldn't stop at an error. It prints every line of the run file as it saves it,
//! and stops the test when its input closes. That also happens if the window is gone, so the test stops then and
//! its run file is completed.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant};
use mogaki::clocks::Clock;
use mogaki::run::Run;
use mogaki::test::Test;

/// An engine that was asked to stop and has printed nothing for this long is stuck. It is longer than the engine
/// itself gives a load to stop.
const QUIET_SECS: f64 = mogaki::engine::STOP_SECS + 3.0;
/// If the last look at the engine is this long ago, the PC was asleep, or the window was held up. The engine's
/// silence in that time wasn't its own doing.
const HELD_UP: Duration = Duration::from_secs(1);
/// How long to wait for a process that was ended by force.
const GONE: Duration = Duration::from_secs(2);

/// Waits up to `limit` for the process to end. True if it has.
fn gone_within(process: &mut Child, limit: Duration) -> bool {
    let waiting = Instant::now();
    loop {
        if !matches!(process.try_wait(), Ok(None)) {
            return true;
        }
        if waiting.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub struct Session {
    engine: Child,
    /// Closing this asks the engine to stop the test.
    input: Option<ChildStdin>,
    lines: Receiver<String>,
    pub run: Run,
    /// When Start was clicked.
    pub started: Instant,
    /// When the engine was asked to stop.
    asked: Option<Instant>,
    /// When its last line came.
    heard: Instant,
    /// When the window last looked for its lines.
    looked: Instant,
    /// When the engine was ended by force.
    killed: Option<Instant>,
    /// The engine has ended and everything it printed was read.
    pub over: bool,
}

impl Session {
    /// `clocks` are the measured clocks that the run is shown with until the engine says which it measures.
    pub fn start(test: &Test, stop_on_error: bool, clocks: &[Clock]) -> std::io::Result<Session> {
        let mut command = Command::new(std::env::current_exe()?);
        command.args([test.name, "--lines", "--runs"]).arg(mogaki::engine::runs_folder()).stdin(Stdio::piped()).stdout(Stdio::piped());
        if !stop_on_error {
            command.arg("--keep-going");
        }
        let mut engine = command.spawn()?;
        let (input, output) = (engine.stdin.take(), engine.stdout.take().expect("the engine's output is a pipe"));
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    return;
                }
            }
        });
        // The test's loads are shown from the click on Start, before the engine has named them.
        let now = mogaki::os::local_time();
        let mut run = Run::of(test).measuring(clocks);
        run.started = now.written();
        Ok(Session { engine, input, lines, run, started: Instant::now(), asked: None, heard: Instant::now(), looked: Instant::now(), killed: None, over: false })
    }

    /// Asks the engine to stop the test. The run's end follows once the loads have stopped. An engine that takes too
    /// long is ended by force (`poll`).
    pub fn stop(&mut self) {
        self.input = None;
        self.asked.get_or_insert_with(Instant::now);
    }

    /// The engine was asked to stop and has gone quiet, as when the driver holds it up. The time that it says it waits
    /// for Windows' log is added to the limit.
    fn stuck(&self) -> bool {
        let quiet = Duration::from_secs_f64(QUIET_SECS + self.run.waiting_for_log.unwrap_or(0.0).clamp(0.0, 60.0));
        self.asked.is_some_and(|asked| asked.elapsed() > quiet && self.heard.elapsed() > quiet)
    }

    /// Takes the lines that have come since the last call. True if the run changed.
    pub fn poll(&mut self) -> bool {
        let turn = self.looked.elapsed();
        self.looked = Instant::now();
        if turn >= HELD_UP {
            self.heard += turn;
            for since in [&mut self.asked, &mut self.killed].into_iter().flatten() {
                *since += turn;
            }
        }
        let changed = self.take_lines();
        if self.over {
            return changed;
        }
        if self.killed.is_none() && self.stuck() {
            // Its loads end with it.
            let _ = self.engine.kill();
            self.killed = Some(Instant::now());
        }
        // Held up inside the driver, it may not end even then. The window doesn't wait for it.
        if self.killed.is_some_and(|killed| killed.elapsed() > GONE) {
            self.ended();
            return true;
        }
        changed
    }

    /// No more lines will come. Without an end by now, the run didn't finish.
    fn ended(&mut self) {
        self.run.closed();
        self.input = None;
        self.over = true;
    }

    fn take_lines(&mut self) -> bool {
        let mut changed = false;
        loop {
            match self.lines.try_recv() {
                Ok(line) => {
                    self.run.take_line(&line);
                    self.heard = Instant::now();
                    changed = true;
                }
                Err(TryRecvError::Empty) => return changed,
                Err(TryRecvError::Disconnected) => {
                    if !self.over {
                        self.ended();
                        changed = true;
                    }
                    return changed;
                }
            }
        }
    }
}

/// The tests that the window has started, each with its current or last run. They are kept until the window
/// closes, so that each test's page has its last result.
///
/// Only the test that was started last can be running, since the window runs one test at a time.
#[derive(Default)]
pub struct Sessions {
    /// By the test's place in `Test::all`.
    of: HashMap<usize, Session>,
    latest: Option<usize>,
}

impl Sessions {
    /// This test's run, or None if the window hasn't started the test.
    pub fn of(&self, test: usize) -> Option<&Session> {
        self.of.get(&test)
    }

    /// The place of the test that was started last.
    pub fn latest_test(&self) -> Option<usize> {
        self.latest
    }

    /// The run that was started last, running or ended.
    pub fn latest(&self) -> Option<&Session> {
        self.of(self.latest?)
    }

    pub fn latest_mut(&mut self) -> Option<&mut Session> {
        self.of.get_mut(&self.latest?)
    }

    /// Adds a test that was started, in place of its run before.
    pub fn started(&mut self, test: usize, session: Session) {
        self.of.insert(test, session);
        self.latest = Some(test);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // The engine stops when its input closes. Give it time for that, then end it by force.
        self.input = None;
        if self.killed.is_none() && !gone_within(&mut self.engine, Duration::from_secs_f64(QUIET_SECS)) {
            let _ = self.engine.kill();
        }
        gone_within(&mut self.engine, GONE);
    }
}

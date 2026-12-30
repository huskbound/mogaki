//! The card's sensors and measured clocks, read in a thread of their own.
//!
//! Each reading is a call into NVIDIA's driver, which may not return while the driver is stuck. So the engine asks
//! this thread for a reading and waits a moment for it. If none comes, the engine goes on without it until the
//! thread answers again. The thread opens what it reads as well, since those are calls into the driver too.

use crate::clocks::{Clock, Clocks};
use crate::nv::nvml::{Sample, Sensors};
use crate::text::NOT_KNOWN;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant};

/// A reading takes some milliseconds, or some tens of them with the XBAR and SYS clocks. One that takes longer than this isn't waited for.
const PATIENCE: Duration = Duration::from_millis(500);

/// Opening the sensors and measuring each clock once usually takes a second or less. If it takes longer than this,
/// the run goes on without them.
const OPENING: Duration = Duration::from_secs(10);
/// A test that is stopped in the meantime waits only this much longer for them. That is more than a healthy driver
/// takes, so a run that is stopped right at its start still says which card it was.
const OPENING_ONCE_STOPPED: Duration = Duration::from_secs(2);

/// What was found when the card's sensors and the clocks were opened.
pub struct Opened {
    /// Why there are no sensor readings. None if there are.
    pub no_sensors: Option<String>,
    /// The card's name and the driver's version, or `NOT_KNOWN`.
    pub gpu: String,
    pub driver: String,
    pub card_memory_mib: Option<u64>,
    /// The clocks that are measured.
    pub clocks: Vec<Clock>,
    /// Why a clock isn't measured, by `Clock::index`. None for one that is.
    pub why_not: [Option<String>; Clock::ALL.len()],
}

/// What the thread has found, as it comes.
enum Found {
    Card { gpu: String, driver: String, memory_mib: Option<u64>, no_sensors: Option<String> },
    /// The clocks that are measured, and why each of the others isn't.
    Clocks(Vec<Clock>, [Option<String>; Clock::ALL.len()]),
}

/// One reading of everything. What the driver didn't give is None.
#[derive(Clone, Copy, Default)]
pub struct Reading {
    pub sensors: Sample,
    /// The measured clocks, by `Clock::index`, in MHz.
    pub clocks: [Option<f64>; Clock::ALL.len()],
}

pub struct Watch {
    ask: Sender<()>,
    answers: Receiver<Reading>,
    /// A reading was asked for and hasn't come yet.
    waiting: bool,
}

impl Watch {
    /// Opens the card's sensors and the clocks in the thread that reads them from then on, and returns what it found.
    /// If the driver doesn't answer for `OPENING`, the run has no readings. Once `stopped` says that the test is to
    /// stop, the driver gets only `OPENING_ONCE_STOPPED` more.
    pub fn start(stopped: impl Fn() -> bool) -> (Watch, Opened) {
        let (ask, asked) = channel();
        let (answer, answers) = channel();
        let (found, opening) = channel();
        std::thread::spawn(move || {
            let tell = |clocks: &Clocks| found.send(Found::Clocks(clocks.read_here(), Clock::ALL.map(|clock| clocks.why_not(clock).map(str::to_string)))).is_ok();
            // When the two clocks are switched off or made up, opening them makes no call into the driver. In that
            // case they are opened first, so that the result is known even if the driver doesn't answer.
            let clocks = crate::variables::CLOCKS.get().map(|_| Clocks::open());
            if clocks.as_ref().is_some_and(|clocks| !tell(clocks)) {
                return;
            }
            let sensors = Sensors::open();
            let (gpu, driver) = sensors.as_ref().map_or((NOT_KNOWN.to_string(), NOT_KNOWN.to_string()), |sensors| (sensors.gpu_name(), sensors.driver_version()));
            let memory_mib = sensors.as_ref().ok().and_then(Sensors::memory).map(|memory| memory.total_mib);
            let (sensors, no_sensors) = match sensors {
                Ok(sensors) => (Some(sensors), None),
                Err(why) => (None, Some(why)),
            };
            if found.send(Found::Card { gpu, driver, memory_mib, no_sensors }).is_err() {
                return;
            }
            let mut clocks = match clocks {
                Some(clocks) => clocks,
                None => {
                    // Opening measures each of the two clocks once.
                    let clocks = Clocks::open();
                    if !tell(&clocks) {
                        return;
                    }
                    clocks
                }
            };
            let mut read = || Reading { sensors: sensors.as_ref().map(Sensors::read).unwrap_or_default(), clocks: clocks.read() };
            while asked.recv().is_ok() && answer.send(read()).is_ok() {}
        });
        let mut opened = Opened { no_sensors: None, gpu: NOT_KNOWN.to_string(), driver: NOT_KNOWN.to_string(), card_memory_mib: None, clocks: Vec::new(), why_not: Default::default() };
        let (mut card, mut clocks) = (false, false);
        let (waiting, mut since_the_stop) = (Instant::now(), None);
        let why = loop {
            match opening.recv_timeout(Duration::from_millis(20)) {
                Ok(Found::Card { gpu, driver, memory_mib, no_sensors }) => {
                    (opened.gpu, opened.driver, opened.card_memory_mib, opened.no_sensors) = (gpu, driver, memory_mib, no_sensors);
                    card = true;
                }
                Ok(Found::Clocks(read, why_not)) => {
                    (opened.clocks, opened.why_not) = (read, why_not);
                    clocks = true;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break "the part of the program that asks the driver ended unexpectedly".to_string(),
            }
            if card && clocks {
                return (Watch { ask, answers, waiting: false }, opened);
            }
            if waiting.elapsed() >= OPENING {
                break format!("the driver didn't answer for {} seconds", OPENING.as_secs());
            }
            if stopped() && since_the_stop.get_or_insert_with(Instant::now).elapsed() >= OPENING_ONCE_STOPPED {
                break "the test was stopped before the driver answered".to_string();
            }
        };
        // The thread may still be in the driver. Nothing is asked of it from here on, so there are no readings. What it
        // has found is kept, and a clock that wasn't going to be read keeps its own reason.
        let (ask, _) = channel();
        let (_, answers) = channel();
        opened.no_sensors.get_or_insert_with(|| why.clone());
        (opened.clocks, opened.why_not) = (Vec::new(), opened.why_not.map(|own| own.or_else(|| Some(why.clone()))));
        (Watch { ask, answers, waiting: true }, opened)
    }

    #[cfg(test)]
    fn of(mut read: impl FnMut() -> Reading + Send + 'static) -> Watch {
        let (ask, asked) = channel();
        let (answer, answers) = channel();
        std::thread::spawn(move || while asked.recv().is_ok() && answer.send(read()).is_ok() {});
        Watch { ask, answers, waiting: false }
    }

    /// The card's readings now. Empty while the driver doesn't answer. A reading that comes later than it was waited
    /// for is returned by the next call: it is a fraction of a second old then.
    pub fn read(&mut self) -> Reading {
        if self.waiting {
            return match self.answers.try_recv() {
                Ok(late) => {
                    self.waiting = false;
                    late
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => Reading::default(),
            };
        }
        let _ = self.ask.send(());
        match self.answers.recv_timeout(PATIENCE) {
            Ok(reading) => reading,
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                self.waiting = true;
                Reading::default()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_that_takes_long_is_done_without_until_it_comes() {
        let mut n = 0;
        let mut watch = Watch::of(move || {
            n += 1;
            if n == 2 {
                std::thread::sleep(PATIENCE * 2);
            }
            Reading { sensors: Sample { temp_c: Some(n), ..Sample::default() }, ..Reading::default() }
        });
        let start = Instant::now();
        assert_eq!((watch.read().sensors.temp_c, watch.read().sensors.temp_c), (Some(1), None));
        // Only the first reading waits for it.
        let once = start.elapsed();
        assert_eq!(watch.read().sensors.temp_c, None);
        assert!(once >= PATIENCE && start.elapsed() < PATIENCE * 2, "{:?}", start.elapsed());
        std::thread::sleep(PATIENCE * 2);
        // The late reading is used once it has come, and the one after it is new.
        assert_eq!((watch.read().sensors.temp_c, watch.read().sensors.temp_c), (Some(2), Some(3)));
    }
}

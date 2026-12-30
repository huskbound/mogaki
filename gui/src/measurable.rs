//! Which of the XBAR and SYS clocks can be measured on this PC. The GUI needs it so that a test's page has the same
//! readings before its run as during it. Each engine finds it out again when it starts.
//!
//! It means opening the driver's libraries and measuring each clock once, which takes longer than everything
//! else that the window does before it is shown. So a thread does it while the window opens, and only the page
//! of a test with an XBAR or a SYS load waits for the result, and not for long: a driver that is stuck may never
//! answer. The window opens on Core, which has neither.
//!
//! The same thread first finds out whether there is an NVIDIA card at all.

use mogaki::clocks::{Clock, Clocks};
use mogaki::test::{Load, Test};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::Duration;

/// The first page that needs the result waits this long for it. If it hasn't come by then, that page and the ones
/// after it are shown without the two clocks, until it comes.
const PATIENCE: Duration = Duration::from_secs(2);

pub enum Measurable {
    /// A thread is finding it out and sends it here. With how long to wait for it.
    Asked(Receiver<Vec<Clock>>, Duration),
    Known(Vec<Clock>),
}

impl Measurable {
    /// Starts the thread. It calls `no_card` if there is no NVIDIA card.
    pub fn ask(no_card: impl FnOnce() + Send + 'static) -> Measurable {
        // Only that thread uses these libraries, and it closes them again.
        Measurable::by(|| {
            if mogaki::loads::no_card() {
                no_card();
            }
            Clocks::open().read_here()
        })
    }

    fn by(find_out: impl FnOnce() -> Vec<Clock> + Send + 'static) -> Measurable {
        let (answer, comes) = channel();
        std::thread::spawn(move || answer.send(find_out()));
        Measurable::Asked(comes, PATIENCE)
    }

    /// The measured clocks that a run of this test can show. Waits a moment for the thread if the test has an XBAR or
    /// a SYS load.
    pub fn of(&mut self, test: &Test) -> &[Clock] {
        if !test.loads.iter().any(|load| matches!(load, Load::Xbar | Load::Sys)) {
            return &[];
        }
        if let Measurable::Asked(comes, patience) = self {
            match comes.recv_timeout(*patience) {
                Ok(clocks) => *self = Measurable::Known(clocks),
                // The thread panicked: there are none.
                Err(RecvTimeoutError::Disconnected) => *self = Measurable::Known(Vec::new()),
                Err(RecvTimeoutError::Timeout) => *patience = Duration::ZERO,
            }
        }
        match self {
            Measurable::Known(clocks) => clocks,
            Measurable::Asked(..) => &[],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn only_a_test_with_an_xbar_or_a_sys_load_waits_for_the_answer() {
        let (answer, comes) = channel();
        let mut clocks = Measurable::by(move || comes.recv().unwrap());
        // There is no answer yet, so waiting for it here would never end.
        assert_eq!(clocks.of(&Test::core()), []);
        assert_eq!(clocks.of(&Test::video()), []);
        assert!(matches!(clocks, Measurable::Asked(..)));
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            answer.send(vec![Clock::Sys]).unwrap();
        });
        assert_eq!(clocks.of(&Test::xbar()), [Clock::Sys]);
        // Now it is known.
        assert!(matches!(clocks, Measurable::Known(_)));
        assert_eq!(clocks.of(&Test::combined()), [Clock::Sys]);
        assert_eq!(clocks.of(&Test::sys()), [Clock::Sys]);
        assert_eq!(clocks.of(&Test::core()), []);
    }

    #[test]
    fn without_an_answer_there_are_none() {
        let mut clocks = Measurable::by(|| panic!("a pretend mistake"));
        assert_eq!(clocks.of(&Test::xbar()), []);
        assert_eq!(clocks.of(&Test::xbar()), []);
    }

    #[test]
    fn a_driver_that_does_not_answer_is_waited_for_once_and_not_for_long() {
        let (answer, comes) = channel();
        let mut clocks = Measurable::by(move || comes.recv().unwrap());
        let start = Instant::now();
        assert_eq!(clocks.of(&Test::xbar()), []);
        let waited = start.elapsed();
        assert!((PATIENCE..PATIENCE * 2).contains(&waited), "{waited:?}");
        assert_eq!(clocks.of(&Test::combined()), []);
        assert_eq!(clocks.of(&Test::sys()), []);
        assert!(start.elapsed() < waited + PATIENCE / 2, "the pages after the first one don't wait");
        // An answer that comes later is taken.
        answer.send(vec![Clock::Xbar]).unwrap();
        while clocks.of(&Test::xbar()).is_empty() {
            assert!(start.elapsed() < PATIENCE * 10, "the answer should have come");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(clocks.of(&Test::xbar()), [Clock::Xbar]);
    }
}

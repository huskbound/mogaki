//! The XBAR and SYS clocks, as the card measures them.
//!
//! NVIDIA's sensor library (NVML) has only the core, memory and video clocks. The Windows driver's own library has a
//! call that measures these two (`nv/nvapi.rs`).
//!
//! They aren't read, and the run file says why:
//! - on Linux, or with a driver that lacks the call;
//! - with more than one NVIDIA card, since it isn't known which one the library lists first;
//! - on a card that isn't an RTX 50. The numbers that stand for the two clocks are known for those cards only, and
//!   another generation might answer with a different clock.
//!
//! The engine measures each clock once with every reading of the sensors, and the run file has the single
//! measurements. They scatter by a percent or two, so the screen shows the mean of the last second (`LastSecond`).
//!
//! `STRESS_CLOCKS=off` leaves the two clocks unread, and `STRESS_CLOCKS=fake` makes up their readings.

use crate::nv::nvml::{Sensors, ARCHITECTURE_BLACKWELL};
use std::collections::VecDeque;

use crate::nv::nvapi::{Measured, NvApi};

/// A clock that is measured.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Clock {
    Xbar,
    Sys,
}

impl Clock {
    pub const ALL: [Clock; 2] = [Clock::Xbar, Clock::Sys];

    pub fn index(self) -> usize {
        self as usize
    }

    /// The name in a run file, where the run's clocks are listed.
    pub fn key(self) -> &'static str {
        match self {
            Clock::Xbar => "xbar",
            Clock::Sys => "sys",
        }
    }

    pub fn from_key(key: &str) -> Option<Clock> {
        Clock::ALL.into_iter().find(|clock| clock.key() == key)
    }

    /// The name of its measurement in the samples of a run file, in MHz.
    pub fn sample_key(self) -> &'static str {
        match self {
            Clock::Xbar => "xbar_mhz",
            Clock::Sys => "sys_mhz",
        }
    }

    fn measured(self) -> Measured {
        match self {
            Clock::Xbar => Measured::Xbar,
            Clock::Sys => Measured::Sys,
        }
    }
}

enum Source {
    Card(NvApi),
    /// Made up (`STRESS_CLOCKS=fake`). The count is of the readings given so far.
    Fake(u32),
}

/// Reads the two clocks.
pub struct Clocks {
    source: Option<Source>,
    /// Why a clock isn't read, by `Clock::index`. None for one that is.
    why_not: [Option<String>; Clock::ALL.len()],
}

impl Clocks {
    /// Finds out which of the two clocks can be read, by measuring each once. One that fails isn't tried again.
    pub fn open() -> Clocks {
        let none = |why: String| Clocks { source: None, why_not: [Some(why.clone()), Some(why)] };
        match crate::variables::CLOCKS.get().as_deref() {
            Some("off") => return none(format!("{}=off", crate::variables::CLOCKS.name)),
            Some("fake") => return Clocks { source: Some(Source::Fake(0)), why_not: [None, None] },
            _ => {}
        }
        if let Err(why) = read_on(Sensors::open().ok().and_then(|sensors| sensors.architecture())) {
            return none(why);
        }
        let api = match NvApi::open() {
            Ok(api) => api,
            Err(why) => return none(why),
        };
        if api.cards > 1 {
            return none(format!("the driver's library lists {} NVIDIA cards, and which of them is under test isn't known", api.cards));
        }
        let why_not = Clock::ALL.map(|clock| measure(&api, clock).err());
        Clocks { source: why_not.iter().any(Option::is_none).then_some(Source::Card(api)), why_not }
    }

    /// The clocks that are read.
    pub fn read_here(&self) -> Vec<Clock> {
        Clock::ALL.into_iter().filter(|clock| self.why_not[clock.index()].is_none()).collect()
    }

    /// Why this clock isn't read. None if it is.
    pub fn why_not(&self, clock: Clock) -> Option<&str> {
        self.why_not[clock.index()].as_deref()
    }

    /// Measures the clocks, by `Clock::index`, in MHz. None for one that isn't read or whose measurement failed.
    pub fn read(&mut self) -> [Option<f64>; Clock::ALL.len()] {
        let reads = Clock::ALL.map(|clock| self.why_not[clock.index()].is_none());
        match &mut self.source {
            None => [None; Clock::ALL.len()],
            // A clock that failed when this was opened isn't tried.
            Some(Source::Card(api)) => Clock::ALL.map(|clock| reads[clock.index()].then(|| measure(api, clock).ok()).flatten()),
            Some(Source::Fake(n)) => {
                *n += 1;
                // Scattered by up to 20 MHz either way, like real measurements.
                let scatter = |turn: u32| (n.wrapping_mul(2_654_435_761).rotate_left(turn) >> 24) as f64 / 255.0 * 40.0 - 20.0;
                [Some(2700.0 + scatter(3)), Some(2750.0 + scatter(11))]
            }
        }
    }
}

/// Whether the two clocks are read on a card of this generation, and if not, why. The generation is NVML's
/// number, or None if the driver doesn't give it.
fn read_on(architecture: Option<u32>) -> Result<(), String> {
    match architecture {
        Some(ARCHITECTURE_BLACKWELL) => Ok(()),
        Some(other) => Err(format!("read on RTX 50 cards only: this card is of another generation (number {other} in NVIDIA's sensor library, where RTX 50 is {ARCHITECTURE_BLACKWELL})")),
        None => Err("read on RTX 50 cards only: the driver doesn't say which generation this card is".to_string()),
    }
}

/// One measurement in MHz. A card that answers 0 can't measure the clock.
fn measure(api: &NvApi, clock: Clock) -> Result<f64, String> {
    match api.measure(clock.measured())? {
        0 => Err("the card gave 0 kHz".to_string()),
        khz => Ok(khz as f64 / 1000.0),
    }
}

/// The time that a shown clock is the mean of, in seconds.
pub const AVERAGED_OVER: f64 = 1.0;

/// Only so many measurements are kept. A run has about four a second. A file in which the time stands still can have
/// any number of them, and all that are kept are added up for each new one.
const MOST_IN_A_SECOND: usize = 100;

/// The mean of a clock's measurements over the last second.
#[derive(Clone, Default, Debug)]
pub struct LastSecond {
    /// When each was measured, in seconds, and what.
    measurements: VecDeque<(f64, f64)>,
}

impl LastSecond {
    /// Takes the measurement made at `t` seconds, and returns the mean of the last second.
    pub fn take(&mut self, t: f64, mhz: f64) -> f64 {
        self.measurements.push_back((t, mhz));
        while self.measurements.len() > MOST_IN_A_SECOND || self.measurements.front().is_some_and(|&(then, _)| then <= t - AVERAGED_OVER) {
            self.measurements.pop_front();
        }
        self.measurements.iter().map(|&(_, mhz)| mhz).sum::<f64>() / self.measurements.len() as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shown_clock_is_the_mean_of_the_last_seconds_measurements() {
        let mut recent = LastSecond::default();
        assert_eq!(recent.take(10.0, 2700.0), 2700.0);
        assert_eq!(recent.take(10.3, 2720.0), 2710.0);
        assert_eq!(recent.take(10.6, 2740.0), 2720.0);
        assert_eq!(recent.take(10.9, 2700.0), 2715.0);
        // The one from 10.0 is more than a second old now.
        assert_eq!(recent.take(11.2, 2720.0), 2720.0);
        // After a pause, only the new one counts.
        assert_eq!(recent.take(20.0, 1400.0), 1400.0);
    }

    #[test]
    fn the_clocks_are_read_on_rtx_50_cards_only() {
        assert_eq!(read_on(Some(10)), Ok(()));
        // RTX 30, RTX 40, NVML's number for a generation that it doesn't know, and a driver that gives none.
        for other in [Some(7), Some(8), Some(0xffff_ffff), None] {
            let why = read_on(other).expect_err("not read");
            assert!(why.starts_with("read on RTX 50 cards only: "), "{why}");
        }
    }

    #[test]
    fn the_clocks_names_in_a_run_file() {
        assert_eq!(Clock::ALL.map(Clock::key), ["xbar", "sys"]);
        assert_eq!(Clock::ALL.map(Clock::sample_key), ["xbar_mhz", "sys_mhz"]);
        assert_eq!((Clock::from_key("sys"), Clock::from_key("core")), (Some(Clock::Sys), None));
        assert_eq!(Clock::ALL.map(Clock::index), [0, 1]);
    }
}

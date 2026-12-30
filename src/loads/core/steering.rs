//! Sets how heavy the frames of the `top` and `low` segments are, by the card's clock.

/// The lightest frame, as a part of the heavy one.
const LIGHTEST: f32 = 0.02;
/// The clock counts as up at this part of the highest clock seen in the run.
pub const UP: f64 = 0.9;

/// If the heaviest frames leave the clock down this many times in a row, a limit is assumed to be holding it down.
const PATIENCE: u32 = 5;
/// While a limit is assumed to be holding the clock down, a drop by this part of the highest clock means the frames
/// got too light.
const DROP: f64 = 0.1;

/// The weight that `top` or `low` has reached. The next segment of the same kind goes on from there.
#[derive(Clone, Copy)]
pub struct Steering {
    pub weight: f32,
    /// `top` looks for the lightest frames that keep the clock up, `low` for the heaviest that leave it down.
    top: bool,
    /// How many times in a row the heaviest frames left the clock down.
    in_vain: u32,
    /// The highest clock since a limit was assumed to be holding it down. None if none is.
    held_best: Option<f64>,
}

impl Steering {
    pub fn top() -> Steering {
        Steering { weight: 0.3, top: true, in_vain: 0, held_best: None }
    }

    pub fn low() -> Steering {
        Steering { weight: 0.04, top: false, in_vain: 0, held_best: None }
    }

    /// Adjusts the weight. `clock` is a part of the highest clock seen, and `held` is whether the driver says that a
    /// limit holds it down.
    ///
    /// `top` gets lighter while the clock stays up and much heavier when it drops. `low` gets heavier while the clock
    /// stays down and much lighter when it rises. If a limit holds the clock down, as on a laptop under heavy frames,
    /// both get lighter.
    pub fn steer(&mut self, clock: f64, held: bool) {
        let too_heavy = self.seems_held(clock) || held || clock >= UP;
        self.weight *= match (self.top, too_heavy) {
            (true, true) => 0.94,
            (true, false) => 1.6,
            (false, false) => 1.08,
            (false, true) => 0.5,
        };
        self.weight = self.weight.clamp(LIGHTEST, 1.0);
    }

    /// Whether a limit seems to hold the clock down, for drivers that don't report it: the heaviest frames didn't
    /// bring the clock up. It then counts as held until the clock drops further, which means the frames got too
    /// light.
    fn seems_held(&mut self, clock: f64) -> bool {
        self.in_vain = if self.weight >= 1.0 { self.in_vain + 1 } else { 0 };
        if self.in_vain >= PATIENCE {
            self.held_best = Some(clock);
        }
        self.held_best = self.held_best.map(|best| best.max(clock)).filter(|best| clock > best - DROP);
        self.held_best.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up card. Its power limit holds the clock to `under_load` of the highest under the heaviest frames. The
    /// power grows with the third power of the clock and with the frames' weight. With frames under `light` the
    /// driver lowers the clock.
    struct Card {
        under_load: f64,
        light: f64,
        /// How many seconds the clock takes to follow.
        slow: f64,
        says_so: bool,
        clock: f64,
    }

    impl Card {
        /// The clock that the power limit allows with frames of this weight.
        fn limit(&self, weight: f64) -> f64 {
            (self.under_load.powi(3) / (0.3 + 0.7 * weight)).cbrt()
        }

        /// One segment of 12 seconds, steered every 0.3. Returns the part of the time that the clock was up, or near
        /// the highest that this card can hold under any load.
        fn segment(&mut self, steering: &mut Steering) -> f64 {
            let (mut up, reachable) = (0, UP.min(self.limit(self.light) * 0.88));
            for tenth in 1..=120 {
                let weight = steering.weight as f64;
                let limit = self.limit(weight);
                let goal = if weight < self.light { 0.5 } else { limit.min(1.0) };
                self.clock += (goal - self.clock) * if self.slow > 0.0 { (0.1 / self.slow).min(1.0) } else { 1.0 };
                if tenth % 3 == 0 {
                    steering.steer(self.clock, self.says_so && weight >= self.light && limit < 1.0);
                }
                up += (self.clock >= reachable) as u32;
            }
            up as f64 / 120.0
        }
    }

    #[test]
    fn a_power_limit_does_not_leave_top_at_the_heaviest_frames() {
        // The clock under load of thin laptops, from NVIDIA's lowest and highest boost clocks of the same chip.
        for under_load in [0.57, 0.62, 0.65, 0.7, 0.75, 0.8] {
            for slow in [0.0, 0.3, 0.6, 1.0] {
                for says_so in [true, false] {
                    let mut card = Card { under_load, light: 0.1, slow, says_so, clock: under_load };
                    let mut steering = Steering::top();
                    // The first segment may be spent on finding the weight.
                    card.segment(&mut steering);
                    // If the driver doesn't report the limit, the frames have to reach the heaviest first each time.
                    let up: Vec<f64> = (0..6).map(|_| card.segment(&mut steering)).collect();
                    let mean = up.iter().sum::<f64>() / up.len() as f64;
                    assert!(mean > if says_so { 0.6 } else { 0.3 }, "{under_load}, {slow} s, {says_so}: up {mean:.2} of the time, {up:.2?}");
                }
            }
        }
    }

    #[test]
    fn a_card_that_no_limit_holds_is_steered_by_its_clock_alone() {
        // With the clock up the frames get lighter, and with it down heavier, whatever their weight.
        for (light, slow) in [(0.29, 0.0), (0.29, 0.3), (0.2, 0.5), (0.45, 0.3)] {
            let mut card = Card { under_load: 1.0, light, slow, says_so: true, clock: 0.5 };
            let (mut steering, mut simple) = (Steering::top(), 0.3f32);
            for _ in 0..150 {
                let goal = if (steering.weight as f64) < light { 0.5 } else { 1.0 };
                card.clock += (goal - card.clock) * if slow > 0.0 { (0.3f64 / slow).min(1.0) } else { 1.0 };
                steering.steer(card.clock, false);
                simple = (simple * if card.clock >= UP { 0.94 } else { 1.6 }).clamp(LIGHTEST, 1.0);
                assert_eq!(steering.weight, simple);
            }
        }
        let (mut low, mut simple) = (Steering::low(), 0.04f32);
        for nth in 0..150 {
            let clock = if nth % 9 < 7 { 0.5 } else { 0.95 };
            low.steer(clock, false);
            simple = (simple * if clock >= UP { 0.5 } else { 1.08 }).clamp(LIGHTEST, 1.0);
            assert_eq!(low.weight, simple);
        }
    }

    #[test]
    fn low_does_not_take_a_clock_that_a_limit_holds_for_one_left_down() {
        // If a limit holds the clock, the frames are too heavy and not too light. They get lighter.
        let mut low = Steering { weight: 0.8, ..Steering::low() };
        low.steer(0.6, true);
        assert!(low.weight < 0.5, "{}", low.weight);
    }
}

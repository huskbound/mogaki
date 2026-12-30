//! Finds how heavy the heavy frame is on this card, by timing drawings when the load starts.

/// One drawing of a heavy frame should take about this long, as a demanding game's frame does.
pub const TARGET_MS: f64 = 17.0;
/// The part of that spent on everything but lighting (4 ms), and the part spent on rays if the card can trace them.
/// The rest goes to the other work of the lighting pass.
const OBJECTS_SHARE: f64 = 4.0 / TARGET_MS;
pub const RAYS_SHARE: f64 = 0.36;
/// How long the job beside the frame would take alone. When they run together, both take longer.
pub const JOB_SHARE: f64 = 6.4 / TARGET_MS;
/// The most ray paths per pixel, in sixteenths: 64 paths. With a lower limit, a very fast card's frames would have a
/// smaller share of ray paths than those of other cards.
pub const MAX_RAYS: u32 = 16 * 64;
const MIN_SCALE: f32 = 0.25;
const MAX_SCALE: f32 = 8.0;
pub const MAX_SHADE: u32 = 96;

/// The longest time a drawing may take on a card for which the smallest scene is still too much.
const LONGEST_TARGET_MS: f64 = 40.0;
/// The most corrections of the scene's scale, and the most tries at a mix whose times fit.
const SCALE_ROUNDS: u32 = 5;
const TRIES: u32 = 3;

/// What a heavy frame is made of, besides the job beside it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mix {
    /// How many objects there are, as a multiple of the numbers in `Sizes`.
    pub scale: f32,
    /// Looks at each pixel: how many times the lighting pass goes over it.
    pub shade: u32,
    /// Ray paths per pixel, in sixteenths. 0: none.
    pub rays: u32,
}

/// Finds the mix for this card, and how many milliseconds a drawing should take: objects until everything but
/// lighting takes its share, then ray paths that take theirs, then looks at each pixel until the time is full.
/// `rays_share` is the part of a drawing's time for the ray paths, or None on a card that can't trace them. `time`
/// draws a mix and returns how many milliseconds a drawing took.
///
/// Other programs that use the card can make a drawing several percent slower, and a single path or look takes less
/// than that. So many of them are timed at once, in turn with none, and the finished drawing is timed again.
pub fn size<E>(rays_share: Option<f64>, mut time: impl FnMut(Mix) -> Result<f64, E>) -> Result<(Mix, f64), E> {
    let mut bare = Mix { scale: 1.0, shade: 1, rays: 0 };
    for round in 1..=SCALE_ROUNDS {
        let (was, objects) = (bare.scale, median([time(bare)?, time(bare)?, time(bare)?]) / (OBJECTS_SHARE * TARGET_MS));
        bare.scale = (was / objects as f32).clamp(MIN_SCALE, MAX_SCALE);
        if round > 1 && ((objects - 1.0).abs() < 0.1 || bare.scale == was) {
            break;
        }
    }

    // If even the smallest scene takes more than its share of the time, the time gets longer, so that enough of it is
    // left for the lighting pass.
    let mut target_ms = TARGET_MS;
    if bare.scale == MIN_SCALE {
        let objects = median([time(bare)?, time(bare)?, time(bare)?]) / OBJECTS_SHARE;
        target_ms = objects.clamp(TARGET_MS, LONGEST_TARGET_MS);
    }

    let mut mix = bare;
    for _ in 0..TRIES {
        mix = bare;
        let mut paths_ms = 0.0;
        if let Some(share) = rays_share {
            let (_, per_path) = cost(target_ms, MAX_RAYS / 16, |paths| time(Mix { rays: paths * 16, ..bare }))?;
            mix.rays = paths_filling(share * target_ms, per_path);
            paths_ms = per_path * mix.rays as f64 / 16.0;
        }
        let (one_look, per_look) = cost(target_ms, MAX_SHADE - 1, |more| time(Mix { shade: 1 + more, ..mix }))?;
        let per_look = per_look.max(target_ms / (2 * MAX_SHADE) as f64);
        mix.shade = (1.0 + (target_ms - one_look) / per_look).round().clamp(1.0, MAX_SHADE as f64) as u32;

        // The finished drawing should take as long as its parts together, and the paths as long as they were sized
        // for.
        let (all, without_paths) = (time(mix)?, time(Mix { rays: 0, ..mix })?);
        let expected = one_look + per_look * (mix.shade - 1) as f64;
        if (all / expected - 1.0).abs() < 0.15 && (all - without_paths - paths_ms).abs() <= 0.3 * paths_ms.max(0.1 * all) {
            break;
        }
    }
    Ok((mix, target_ms))
}

/// Times a drawing with none and with some of what `time` takes a number of, three times in turn. Returns the
/// milliseconds with none, and the milliseconds that each one adds. "Some" is how many take about a quarter of the
/// drawing's time, estimated from a first timing of one, and at most `most`.
fn cost<E>(target_ms: f64, most: u32, mut time: impl FnMut(u32) -> Result<f64, E>) -> Result<(f64, f64), E> {
    let one = time(1)? - time(0)?;
    let some = (target_ms / 4.0 / one.max(1e-3)).round().clamp(1.0, most as f64) as u32;
    let (mut none, mut more) = ([0.0; 3], [0.0; 3]);
    for turn in 0..3 {
        none[turn] = time(0)?;
        more[turn] = (time(some)? - none[turn]) / some as f64;
    }
    Ok((median(none), median(more)))
}

fn median(mut three: [f64; 3]) -> f64 {
    three.sort_unstable_by(f64::total_cmp);
    three[1]
}

/// How many ray paths per pixel take `ms`, in sixteenths, if one path per pixel takes `per_path_ms`. At least one
/// sixteenth and at most `MAX_RAYS`.
fn paths_filling(ms: f64, per_path_ms: f64) -> u32 {
    let per_path = per_path_ms.max(ms * 16.0 / MAX_RAYS as f64);
    ((ms / per_path * 16.0).round() as u32).clamp(1, MAX_RAYS)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up card. The number is how many times slower it is than the times below, which are milliseconds for a
    /// drawing: all passes but lighting with `scale` objects, a ray path, and a look.
    #[derive(Clone, Copy)]
    struct Card(f64);

    impl Card {
        const PATH: f64 = 0.494;
        const LOOK: f64 = 0.335;

        fn objects(self, mix: Mix) -> f64 {
            self.0 * (1.0 + 2.07 * mix.scale as f64)
        }
        fn rays(self, mix: Mix) -> f64 {
            self.0 * Self::PATH * mix.rays as f64 / 16.0
        }
        fn looks(self, mix: Mix) -> f64 {
            self.0 * Self::LOOK * (mix.shade - 1) as f64
        }
        fn drawing(self, mix: Mix) -> f64 {
            self.objects(mix) + self.rays(mix) + self.looks(mix)
        }
        /// Runs `size` for this card, with each timing changed to `disturbed(number of the timing, its true time)`.
        fn sized(self, mut disturbed: impl FnMut(usize, f64) -> f64) -> (Mix, f64) {
            let mut nth = 0;
            let timed = |mix: Mix| {
                nth += 1;
                Ok::<f64, ()>(disturbed(nth - 1, self.drawing(mix)))
            };
            size(Some(RAYS_SHARE), timed).unwrap()
        }
        /// The parts of a drawing's time for the ray paths and for the looks.
        fn shares(self, mix: Mix) -> (f64, f64) {
            (self.rays(mix) / self.drawing(mix), self.looks(mix) / self.drawing(mix))
        }
    }

    /// The card that the times above belong to.
    const REFERENCE: Card = Card(1.0);
    const LOOKS_SHARE: f64 = 1.0 - OBJECTS_SHARE - RAYS_SHARE;
    /// Made-up cards, named by how fast they are beside `REFERENCE`.
    const FASTER: [(&str, Card); 3] = [("1.32 times faster", Card(0.755)), ("1.52 times faster", Card(0.657)), ("twice as fast", Card(0.5))];
    const SLOWER: [(&str, Card); 5] = [("1.4 times slower", Card(1.4)), ("1.91 times slower", Card(1.91)), ("3.11 times slower", Card(3.11)), ("5.25 times slower", Card(5.25)), ("7.1 times slower", Card(7.1))];

    #[test]
    fn the_reference_card_gets_the_usual_mix() {
        let (mix, target) = REFERENCE.sized(|_, ms| ms);
        assert!((1.38..=1.5).contains(&mix.scale) && (12.1..=12.7).contains(&(mix.rays as f64 / 16.0)) && (20..=22).contains(&mix.shade), "{mix:?}");
        assert_eq!(target, TARGET_MS);
        // The scene's scale also stays the same when one timing is off.
        for which in 0..40 {
            let off = REFERENCE.sized(|nth, ms| if nth == which { ms * 1.1 } else { ms }).0;
            assert!((off.scale / mix.scale - 1.0).abs() < 0.05, "timing {which}: scale {} in place of {}", off.scale, mix.scale);
        }
    }

    #[test]
    fn a_faster_card_gets_the_same_shares() {
        for (name, card) in FASTER {
            let (mix, target) = card.sized(|_, ms| ms);
            let (rays, looks) = card.shares(mix);
            assert!((rays - RAYS_SHARE).abs() < 0.02 && (looks - LOOKS_SHARE).abs() < 0.03 && target == TARGET_MS, "{name}: {mix:?}, {rays} {looks}");
        }
    }

    #[test]
    fn a_busy_pc_does_not_change_the_mix() {
        for (name, card) in [("the reference", REFERENCE)].into_iter().chain(FASTER).chain(SLOWER) {
            let (undisturbed, _) = card.sized(|_, ms| ms);
            let same = |what: String, mix: Mix| {
                let ((rays, looks), (rays_then, looks_then)) = (card.shares(undisturbed), card.shares(mix));
                assert!((rays - rays_then).abs() < 0.1 && (looks - looks_then).abs() < 0.1, "{name}, {what}: {mix:?} in place of {undisturbed:?}");
            };
            // Any one timing slower, by a little as when another program uses the card, or by much more.
            for slower in [1.03, 1.05, 1.08, 1.1, 1.5] {
                for which in 0..40 {
                    same(format!("timing {which} x {slower}"), card.sized(|nth, ms| if nth == which { ms * slower } else { ms }).0);
                }
            }
            // Slower from some point on, or until some point.
            for from in 0..40 {
                same(format!("slower from timing {from} on"), card.sized(|nth, ms| if nth >= from { ms * 1.1 } else { ms }).0);
                same(format!("slower until timing {from}"), card.sized(|nth, ms| if nth < from { ms * 1.1 } else { ms }).0);
            }
            // Every timing off by up to a twentieth, each by a different amount.
            for seed in 0..200 {
                same(format!("noise {seed}"), card.sized(|nth, ms| ms * (1.0 + 0.05 * (crate::loads::hash(seed * 1000 + nth as u32) >> 8) as f64 / 16_777_216.0)).0);
            }
        }
    }

    #[test]
    fn a_slow_card_gets_longer_frames_and_the_same_shares() {
        for (name, card) in SLOWER {
            let (mix, target) = card.sized(|_, ms| ms);
            let (rays, looks) = card.shares(mix);
            assert!((rays - RAYS_SHARE).abs() < 0.05 && (looks - LOOKS_SHARE).abs() < 0.06, "{name}: {mix:?} in {target} ms, {rays} {looks}");
            assert!((TARGET_MS..=LONGEST_TARGET_MS).contains(&target) && (card.drawing(mix) / target - 1.0).abs() < 0.1, "{name}: {mix:?} in {target} ms, {}", card.drawing(mix));
        }
        // The time is longer only if the scene can't be made small enough.
        assert_eq!(Card(1.91).sized(|_, ms| ms).1, TARGET_MS);
    }

    #[test]
    fn a_faster_card_gets_the_same_share_of_ray_paths() {
        let paths = |per_path_ms: f64| paths_filling(RAYS_SHARE * TARGET_MS, per_path_ms) as f64 / 16.0;
        // A card on which one path per pixel takes about half a millisecond gets about 12.
        assert_eq!((paths(0.494), paths(0.5)), (12.375, 12.25));
        // A card twice as fast at them gets twice as many, and one four times as fast four times as many: the same
        // part of the drawing either way.
        assert_eq!((paths(0.25), paths(0.125)), (24.5, 48.9375));
        for per_path_ms in [0.5, 0.25, 0.125, 0.1] {
            let share = paths(per_path_ms) * per_path_ms / TARGET_MS;
            assert!((share - RAYS_SHARE).abs() < 0.005, "{per_path_ms} ms a path: {share}");
        }
        // The limits: 64 paths on a card that is faster still, and a sixteenth of a path on one that can hardly
        // trace.
        assert_eq!((paths(0.05), paths(0.0), paths(-0.2), paths(5000.0)), (64.0, 64.0, 64.0, 0.0625));
        // A share set by a variable has the same limit.
        assert_eq!(paths_filling(0.9 * TARGET_MS, 0.5) as f64 / 16.0, 30.625);
        assert_eq!(paths_filling(0.95 * TARGET_MS, 0.1) as f64 / 16.0, 64.0);
    }
}

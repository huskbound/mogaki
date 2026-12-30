//! Reduces a series to the plot's width, and finds the value axis, the time labels and the reading nearest to a
//! time. No Slint types.

/// The stretch of time shown, in seconds since the run's start.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub t0: f64,
    pub t1: f64,
}

impl View {
    pub fn span(&self) -> f64 {
        self.t1 - self.t0
    }

    /// Zooms by `factor` (< 1 zooms in), keeping the time at fraction `at` (0..1) in place.
    pub fn zoom(&self, at: f64, factor: f64, full: View, min_span: f64) -> View {
        let span = (self.span() * factor).clamp(min_span.min(full.span()), full.span());
        if span >= full.span() {
            return full;
        }
        let pivot = self.t0 + self.span() * at;
        let t0 = pivot - span * at;
        View { t0, t1: t0 + span }.clamped(full)
    }

    /// Moves by `fraction` of the span (positive is later in time).
    pub fn pan(&self, fraction: f64, full: View) -> View {
        let d = self.span() * fraction;
        View { t0: self.t0 + d, t1: self.t1 + d }.clamped(full)
    }

    /// The same span, moved to lie inside `full`. A span that is as long or longer becomes `full` itself, because
    /// rounding can make `full.t1 - span` differ from `full.t0`.
    pub fn clamped(self, full: View) -> View {
        let span = self.span();
        if span >= full.span() * (1.0 - 1e-12) {
            return full;
        }
        let t0 = self.t0.clamp(full.t0, (full.t1 - span).max(full.t0));
        View { t0, t1: t0 + span }
    }
}

/// A point of a reduced series: x in plot pixels, the raw value, and whether a new line
/// starts here (after a gap or a reading without this value).
#[derive(Clone, Copy, Debug)]
pub struct Pt {
    pub x: f32,
    pub v: f32,
    pub new_line: bool,
}

#[derive(Default)]
pub struct Reduced {
    pub pts: Vec<Pt>,
    /// Range of the values inside the view; NaN when there are none.
    pub min: f32,
    pub max: f32,
    /// True when each pixel column holds the minimum and maximum of several rows.
    pub columns: bool,
}

/// Reduces `values` over `view` to `width` pixel columns.
///
/// Zoomed out, each column keeps the minimum and maximum of its rows, in the order they occur, so a spike of
/// one sample is still visible. Once there are fewer than two rows per column, every row is kept at its exact
/// position, plus one row on either side of the view. The row after the view is left out if it starts a new line.
/// A missing value (NaN) or a pause in the readings (`breaks`) does that.
pub fn reduce(time: &[f64], values: &[f32], breaks: &[usize], view: View, width: u32) -> Reduced {
    let mut out = Reduced { pts: Vec::with_capacity(width as usize * 2 + 4), min: f32::INFINITY, max: f32::NEG_INFINITY, columns: false };
    if time.is_empty() || width == 0 || view.span() <= 0.0 {
        out.min = f32::NAN;
        out.max = f32::NAN;
        return out;
    }
    let first = time.partition_point(|&t| t < view.t0);
    let end = time.partition_point(|&t| t <= view.t1);
    let px_per_s = width as f64 / view.span();
    let mut new_line = true;

    if end - first < 2 * width as usize {
        // Every row, with one row either side so that a line reaches the edges.
        let lo = first.saturating_sub(1);
        let hi = (end + 1).min(time.len());
        let mut next_break = breaks.partition_point(|&b| b < lo);
        for r in lo..hi {
            if next_break < breaks.len() && breaks[next_break] == r {
                new_line = true;
                next_break += 1;
            }
            let v = values[r];
            if v.is_nan() {
                new_line = true;
                continue;
            }
            if r >= end && new_line {
                // Nothing in the view leads to it.
                break;
            }
            if r >= first && r < end {
                out.min = out.min.min(v);
                out.max = out.max.max(v);
            }
            out.pts.push(Pt { x: ((time[r] - view.t0) * px_per_s) as f32, v, new_line });
            new_line = false;
        }
    } else {
        out.columns = true;
        // Per pixel column: the minimum and maximum, in time order.
        struct Acc {
            col: i64,
            lo: (usize, f32),
            hi: (usize, f32),
            n: u32,
        }
        let mut acc = Acc { col: -1, lo: (0, 0.0), hi: (0, 0.0), n: 0 };
        let flush = |acc: &mut Acc, out: &mut Reduced, new_line: &mut bool| {
            if acc.n == 0 {
                return;
            }
            let x = acc.col as f32 + 0.5;
            let (a, b) = if acc.lo.0 <= acc.hi.0 { (acc.lo, acc.hi) } else { (acc.hi, acc.lo) };
            out.pts.push(Pt { x, v: a.1, new_line: *new_line });
            if a.0 != b.0 {
                out.pts.push(Pt { x, v: b.1, new_line: false });
            }
            out.min = out.min.min(acc.lo.1);
            out.max = out.max.max(acc.hi.1);
            *new_line = false;
            acc.n = 0;
        };
        let last_col = width as i64 - 1;
        let mut next_break = breaks.partition_point(|&b| b < first);
        for r in first..end {
            if next_break < breaks.len() && breaks[next_break] == r {
                flush(&mut acc, &mut out, &mut new_line);
                new_line = true;
                next_break += 1;
            }
            let v = values[r];
            if v.is_nan() {
                flush(&mut acc, &mut out, &mut new_line);
                new_line = true;
                continue;
            }
            let col = (((time[r] - view.t0) * px_per_s) as i64).min(last_col);
            if col != acc.col {
                flush(&mut acc, &mut out, &mut new_line);
                acc.col = col;
            }
            if acc.n == 0 {
                acc.lo = (r, v);
                acc.hi = (r, v);
            } else if v < acc.lo.1 {
                acc.lo = (r, v);
            } else if v > acc.hi.1 {
                acc.hi = (r, v);
            }
            acc.n += 1;
        }
        flush(&mut acc, &mut out, &mut new_line);
    }
    if out.min > out.max {
        out.min = f32::NAN;
        out.max = f32::NAN;
    }
    out
}

/// The value axis of a strip, from zero at the bottom to `hi` at the top. Both ends are labelled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Axis {
    pub hi: f64,
    /// How many decimals the label of `hi` needs.
    pub decimals: usize,
}

fn nice_step(raw: f64) -> f64 {
    let p = 10f64.powf(raw.log10().floor());
    let m = raw / p;
    p * if m <= 1.0 {
        1.0
    } else if m <= 2.0 {
        2.0
    } else if m <= 2.5 {
        2.5
    } else if m <= 5.0 {
        5.0
    } else {
        10.0
    }
}

/// An axis from zero to a round number above `max`, for values that are shown with `decimals` decimals.
///
/// - The round number is at least a twentieth above the highest value. Round numbers are a tenth of the axis
///   apart or more, so a slightly higher value seldom needs a new axis, and the highest value is at least three
///   quarters of the way up.
/// - The label of the top needs no more decimals than the values have.
pub fn axis_from_zero(max: f32, decimals: usize) -> Axis {
    let finest = 10f64.powi(-(decimals as i32));
    // No values, or none above zero: the smallest axis.
    let need = if max > 0.0 { max as f64 * 1.05 } else { 0.0 };
    let mut step = if need > 0.0 { nice_step(need / 10.0).max(finest) } else { finest };
    let whole = |x: f64| (x.round() - x).abs() < 1e-9;
    if !whole(step / finest) {
        // 2.5 where the values are whole numbers: the next round step, 5.
        step = nice_step(step * 1.5);
    }
    let decimals = (0..6).find(|&d| whole(step * 10f64.powi(d))).unwrap_or(6) as usize;
    Axis { hi: ((need / step - 1e-9).ceil() * step).max(step), decimals }
}

/// The times to label in the view: round times counted from `origin`, far enough apart for their labels.
/// Each is given in seconds since the run's start and in seconds since `origin`.
pub fn time_ticks(view: View, origin: f64, width_px: f32, min_gap_px: f32) -> Vec<(f64, f64)> {
    const STEPS: [f64; 19] = [1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1_800.0, 3_600.0, 7_200.0, 10_800.0, 21_600.0, 43_200.0, 86_400.0, 172_800.0];
    if !(view.span() > 0.0 && view.span().is_finite()) {
        return Vec::new();
    }
    let want = view.span() * min_gap_px as f64 / width_px.max(1.0) as f64;
    // Beyond two days a round number of days, so that the labels always fit.
    let step = STEPS.iter().copied().find(|&s| s >= want).unwrap_or_else(|| nice_step(want / 86_400.0) * 86_400.0);
    let mut out = Vec::new();
    // The tolerance keeps a label right at the view's start when rounding puts it just outside.
    let mut k = ((view.t0 - origin) / step - 1e-9).ceil();
    while origin + k * step <= view.t1 {
        out.push((origin + k * step, k * step));
        k += 1.0;
    }
    out
}

/// The row nearest to time `t`, or None if `t` falls inside a pause in the readings.
pub fn nearest_row(time: &[f64], breaks: &[usize], t: f64) -> Option<usize> {
    if time.is_empty() {
        return None;
    }
    let i = time.partition_point(|&x| x < t);
    if i > 0 && i < time.len() && time[i] > t && breaks.binary_search(&i).is_ok() {
        return None; // between the last row before a pause and the first after it
    }
    let r = match i {
        0 => 0,
        i if i >= time.len() => time.len() - 1,
        i => {
            if t - time[i - 1] <= time[i] - t {
                i - 1
            } else {
                i
            }
        }
    };
    Some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reproducible pseudo-random numbers.
    struct Dice(u64);
    impl Dice {
        fn roll(&mut self) -> f64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
        }

        fn between(&mut self, a: f64, b: f64) -> f64 {
            a + (b - a) * self.roll()
        }
    }

    /// For random readings and stretches of time: every reading in view is within what is drawn at its place, no
    /// value is drawn that wasn't read, and no line crosses a pause or a missing value.
    #[test]
    fn no_reading_is_lost_and_none_is_made_up() {
        let mut dice = Dice(1);
        let (mut in_columns, mut row_by_row, mut gaps) = (0, 0, 0);
        for case in 0..600 {
            // Readings a third of a second apart with some drops and peaks, pauses and missing values.
            let n = dice.between(1.0, 4000.0) as usize;
            let (mut time, mut values, mut breaks, mut t) = (Vec::new(), Vec::new(), Vec::new(), 0.0);
            for row in 0..n {
                let pause = dice.roll() < 0.004;
                t += if pause { dice.between(3.0, 200.0) } else { dice.between(0.25, 0.4) };
                if pause && row > 0 {
                    breaks.push(row);
                }
                time.push(t);
                values.push(if dice.roll() < 0.01 { f32::NAN } else if dice.roll() < 0.01 { dice.between(0.0, 9000.0) as f32 } else { dice.between(3900.0, 4000.0) as f32 });
            }
            let width = dice.between(40.0, 900.0) as u32;
            // Sometimes a view that begins just after a reading that follows a pause.
            let t0 = match breaks.first() {
                Some(&b) if case % 3 == 0 => time[b] + 0.01,
                _ => dice.between(-5.0, t),
            };
            let view = View { t0, t1: t0 + dice.between(5.0, t + 10.0) };
            let reduced = reduce(&time, &values, &breaks, view, width);
            if reduced.columns { in_columns += 1 } else { row_by_row += 1 }

            let x_of = |t: f64| ((t - view.t0) / view.span() * width as f64) as f32;
            let place = |t: f64| if reduced.columns { x_of(t).floor().min(width as f32 - 1.0) + 0.5 } else { x_of(t) };
            let mut highest = f32::NEG_INFINITY;
            for (&t, &v) in time.iter().zip(&values).filter(|(t, v)| (view.t0..=view.t1).contains(*t) && !v.is_nan()) {
                let here = || reduced.pts.iter().filter(|pt| (pt.x - place(t)).abs() < 1e-2 * width as f32 / 40.0);
                let (low, high) = here().fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), pt| (low.min(pt.v), high.max(pt.v)));
                assert!(low <= v && v <= high, "case {case}: the reading {v} at {t} isn't between {low} and {high}, which is drawn there");
                highest = highest.max(v);
            }
            assert!(reduced.pts.iter().all(|pt| values.contains(&pt.v)), "case {case}: a value that wasn't read");
            assert!(highest == reduced.max || highest == f32::NEG_INFINITY && reduced.max.is_nan(), "case {case}: {highest} and {}", reduced.max);

            // The row after a pause or a missing value begins a new line, unless both sides are in one column, which
            // has a single span.
            for row in 1..n {
                let missing = values[row - 1].is_nan();
                if values[row].is_nan() || time[row] > view.t1 || !(missing || breaks.contains(&row)) {
                    continue;
                }
                let Some(before) = (0..row).rev().find(|&row| !values[row].is_nan()).filter(|&row| time[row] >= view.t0) else { continue };
                if (place(time[row]) - place(time[before])).abs() < 1.0 {
                    continue;
                }
                let first = reduced.pts.iter().find(|pt| pt.x >= place(time[row]) - 1e-3).expect("the reading has a point");
                assert!(first.new_line, "case {case}: a line over the gap before {}", time[row]);
                gaps += 1;
            }
        }
        assert!(in_columns > 100 && row_by_row > 100 && gaps > 500, "{in_columns} zoomed out, {row_by_row} not, {gaps} gaps");
    }

    #[test]
    fn a_line_reaches_the_views_edges_but_not_out_of_a_pause() {
        // Readings a second apart, with a pause before 100 s and a missing value at 103 s.
        let (time, breaks) = ([0.0, 1.0, 2.0, 100.0, 101.0, 102.0, 103.0, 104.0], [3]);
        let values = [1.0, 1.0, 1.0, 5.0, 5.0, 5.0, f32::NAN, 9.0];
        let last = |t0: f64, t1: f64| reduce(&time, &values, &breaks, View { t0, t1 }, 100).pts.last().map(|pt| pt.v);
        // One line goes through the view, from the reading before it to the one after it, so it reaches both edges.
        let through = reduce(&time, &values, &breaks, View { t0: 0.5, t1: 1.5 }, 100).pts;
        assert_eq!(through.iter().map(|pt| (pt.x, pt.new_line)).collect::<Vec<_>>(), [(-50.0, true), (50.0, false), (150.0, false)]);
        // The view ends in the pause: the reading after it belongs to a later time, and nothing in the view leads to it.
        assert_eq!(last(0.0, 50.0), Some(1.0));
        // The same where the value is missing.
        assert_eq!(last(99.0, 103.5), Some(5.0));
        // All of the view is in the pause. The reading before it is left of the view, where nothing is drawn.
        assert!(reduce(&time, &values, &breaks, View { t0: 20.0, t1: 50.0 }, 100).pts.iter().all(|pt| pt.x < 0.0));
        // A reading at the view's very end is in the view.
        assert_eq!(last(0.0, 100.0), Some(5.0));
    }

    #[test]
    fn there_are_never_more_time_labels_than_fit() {
        // A damaged file can have any time in it.
        for span in [1.0, 60.0, 86_400.0, 5_184_000.0, 1e9, 1e12, 1e300] {
            let ticks = time_ticks(View { t0: 0.0, t1: span }, 0.0, 716.0, 80.0);
            assert!(ticks.len() <= 716 / 80 + 1 && (!(60.0..1e10).contains(&span) || ticks.len() >= 3), "{} labels for {span} s", ticks.len());
        }
        assert!(time_ticks(View { t0: 0.0, t1: f64::INFINITY }, 0.0, 716.0, 80.0).is_empty());
    }

    #[test]
    fn a_reading_after_a_pause_is_pointed_at_at_its_own_time() {
        let (time, breaks) = ([0.0, 0.3, 10.0, 10.3], [2]);
        assert_eq!([0.2, 5.0, 9.99, 10.0, 10.1].map(|t| nearest_row(&time, &breaks, t)), [Some(1), None, None, Some(2), Some(2)]);
    }

    #[test]
    fn spike_survives_full_zoom_out() {
        let n = 100_000;
        let time: Vec<f64> = (0..n).map(|i| i as f64).collect();
        let mut v = vec![1.0f32; n];
        v[54_321] = 9.0;
        let r = reduce(&time, &v, &[], View { t0: 0.0, t1: n as f64 }, 1_000);
        assert!(r.columns);
        assert_eq!(r.max, 9.0);
        assert!(r.pts.iter().any(|p| p.v == 9.0 && (p.x - 543.5).abs() < 1.0));
        assert!(r.pts.len() <= 2_000);
    }

    #[test]
    fn a_column_keeps_its_lowest_and_highest_in_the_order_they_were_read() {
        // Ten readings to each of four columns: up in the first two, down in the last two. The last reading is at the
        // very end of the view.
        let time: Vec<f64> = (0..=40).map(|i| i as f64).collect();
        let values: Vec<f32> = (0..=40).map(|i| if i < 20 { i % 10 } else { 9 - i % 10 }).map(|v| v as f32).collect();
        let r = reduce(&time, &values, &[], View { t0: 0.0, t1: 40.0 }, 4);
        assert!(r.columns);
        assert_eq!(r.pts.iter().map(|pt| (pt.x, pt.v)).collect::<Vec<_>>(), [(0.5, 0.0), (0.5, 9.0), (1.5, 0.0), (1.5, 9.0), (2.5, 9.0), (2.5, 0.0), (3.5, 9.0), (3.5, 0.0)]);
    }

    #[test]
    fn nan_and_break_start_new_lines() {
        let time: Vec<f64> = (0..100).map(|i| i as f64 + if i >= 60 { 500.0 } else { 0.0 }).collect();
        let mut v = vec![1.0f32; 100];
        v[20] = f32::NAN;
        let r = reduce(&time, &v, &[60], View { t0: 0.0, t1: 600.0 }, 1_000);
        assert!(!r.columns);
        let starts: Vec<usize> = r.pts.iter().enumerate().filter(|(_, p)| p.new_line).map(|(i, _)| i).collect();
        assert_eq!(starts, vec![0, 20, 59]);
    }

    #[test]
    fn zoom_keeps_pivot() {
        let full = View { t0: 0.0, t1: 1_000.0 };
        let z = full.zoom(0.25, 0.5, full, 10.0);
        assert!((z.t0 + z.span() * 0.25 - 250.0).abs() < 1e-9);
        assert!((z.span() - 500.0).abs() < 1e-9);
        let p = z.pan(10.0, full);
        assert_eq!(p.t1, 1_000.0);
        // A run shorter than the shortest zoom: all of it stays in view.
        let short = View { t0: 0.0, t1: 2.0 };
        assert_eq!(short.zoom(0.5, 0.5, short, 5.0), short);
    }

    #[test]
    fn an_axis_goes_from_zero_to_a_round_number_above_the_values() {
        let top = |max: f32, decimals: usize| axis_from_zero(max, decimals).hi;
        // Typical readings under load: temperature, power, two clocks. Then the loads' speeds.
        assert_eq!((top(64.0, 0), top(310.0, 0), top(2_900.0, 0), top(2_600.0, 0)), (70.0, 350.0, 3_500.0, 3_000.0));
        assert_eq!((top(4_100.0, 0), top(150.0, 1), top(170.0, 0), top(40.0, 0)), (4_500.0, 160.0, 180.0, 45.0));
        // A whole top is labelled without decimals, also for values with one.
        assert_eq!(axis_from_zero(150.0, 1).decimals, 0);
        // A step of 2.5 for values with a decimal, and the next round step for whole numbers.
        assert_eq!((axis_from_zero(21.0, 1), axis_from_zero(21.0, 0)), (Axis { hi: 22.5, decimals: 1 }, Axis { hi: 25.0, decimals: 0 }));
        // Small values.
        assert!((top(0.82, 1) - 0.9).abs() < 1e-9 && axis_from_zero(0.82, 1).decimals == 1);
        // Nothing but zero, and no values at all.
        assert_eq!((top(0.0, 0), top(f32::NAN, 0), top(0.0, 1)), (1.0, 1.0, 0.1));
        // There is room above the highest value, which is at least three quarters of the way up.
        for max in (20..6_000).map(|i| i as f32 * 1.37) {
            let hi = top(max, 0);
            assert!(hi >= max as f64 * 1.05 - 1e-6 && max as f64 >= 0.75 * hi, "{max} on an axis to {hi}");
        }
    }

    #[test]
    fn an_axis_seldom_changes_as_the_values_rise() {
        // A card that warms up from 40 to 90 degrees, a tenth of a degree at a time.
        let tops: Vec<f64> = (400..=900).map(|tenths| axis_from_zero(tenths as f32 / 10.0, 0).hi).collect();
        assert!(tops.windows(2).all(|pair| pair[1] >= pair[0]), "an axis never comes back down");
        let mut each = tops.clone();
        each.dedup();
        assert_eq!(each, [45.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0]);
        // A clock that varies by some MHz under load, and power in tenths of a watt. The clock keeps one axis, and the power
        // changes its axis once.
        assert!((2_860..=2_950).all(|mhz| axis_from_zero(mhz as f32, 0).hi == 3_500.0));
        assert!((2_700..=3_000).all(|tenths| axis_from_zero(tenths as f32 / 10.0, 0).hi == 350.0 || tenths <= 2_857));
    }

    #[test]
    fn a_stretch_longer_than_the_run_becomes_the_run() {
        // Runs that don't begin at zero. With these numbers `t1 - (t1 - t0)` is slightly less or more than `t0`.
        for (t0, t1) in [(0.1, 0.7), (0.3, 0.9), (8.213, 14.527), (0.2, 6.47), (3.0, 4.0)] {
            let full = View { t0, t1 };
            assert_eq!(View { t0: t0 + 2.25, t1: t0 + 17.25 }.clamped(full), full);
            assert_eq!(View { t0: t0 - 5.0, t1: t1 + 5.0 }.clamped(full), full);
            assert_eq!(full.zoom(0.3, 4.0, full, 5.0), full, "zoomed out of all of it");
            assert_eq!(full.pan(0.5, full), full);
            // A shorter one keeps its length and stays inside.
            let part = View { t0: t1 - 0.1, t1: t1 + 0.1 }.clamped(full);
            assert!(part.t0 >= t0 && (part.span() - 0.2).abs() < 1e-9 && (part.t1 - t1).abs() < 1e-9);
        }
    }

    #[test]
    fn time_is_labelled_at_round_times_since_the_test_began() {
        // 66 minutes on 720 pixels, the test having begun 9.7 s into the run.
        let ticks = time_ticks(View { t0: 0.0, t1: 4_000.0 }, 9.7, 720.0, 80.0);
        assert_eq!(ticks.iter().map(|t| t.1).collect::<Vec<_>>(), [0.0, 600.0, 1_200.0, 1_800.0, 2_400.0, 3_000.0, 3_600.0]);
        assert!((ticks[1].0 - 609.7).abs() < 1e-9);
        // Zoomed in on the seconds before the test began.
        let ticks = time_ticks(View { t0: 2.0, t1: 12.0 }, 9.7, 720.0, 80.0);
        assert_eq!(ticks.iter().map(|t| t.1).collect::<Vec<_>>(), [-6.0, -4.0, -2.0, 0.0, 2.0]);
        // A view that begins where the test did has the label 0:00, even if rounding has moved its start a little.
        for t0 in [0.213, 0.213 + 8.0 - 8.0, 0.1 + 60.0 - 60.0, 0.1] {
            assert_eq!(time_ticks(View { t0, t1: t0 + 8.0 }, if t0 > 0.2 { 0.213 } else { 0.1 }, 716.0, 80.0)[0].1, 0.0);
        }
    }

    #[test]
    fn the_nearest_reading_is_found_but_not_across_a_pause() {
        let time = [0.0, 1.0, 2.0, 30.0, 31.0];
        assert_eq!(nearest_row(&time, &[3], 1.4), Some(1));
        assert_eq!(nearest_row(&time, &[3], 1.6), Some(2));
        assert_eq!(nearest_row(&time, &[3], 15.0), None);
        assert_eq!(nearest_row(&time, &[3], 99.0), Some(4));
        assert_eq!(nearest_row(&[], &[], 1.0), None);
    }
}

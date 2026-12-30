//! Draws the chart's strips into an RGB image owned by the caller: background, grid lines, series and error
//! markers. No Slint types.
//!
//! The image is opaque RGB because Slint's software renderer copies such an image, but blends one with
//! transparency pixel by pixel.

use crate::reduce::Pt;

/// A series ready to draw: its colour and its reduced points.
pub struct Line<'a> {
    pub rgb: [u8; 3],
    /// How much of the colour the area under the line has at the strip's top, fading to none at the bottom. 0 for
    /// no shade.
    pub shade: f32,
    pub pts: &'a [Pt],
}

/// Everything one strip needs, in physical pixels.
pub struct Panel<'a> {
    pub w: u32,
    pub h: u32,
    /// Physical pixels per logical pixel (the window's scale factor).
    pub scale: f32,
    pub bg: [u8; 3],
    pub grid: [u8; 3],
    /// The x of the vertical grid lines.
    pub grid_x: &'a [f32],
    /// The values at the top and the bottom of the strip's axis.
    pub v_top: f32,
    pub v_bottom: f32,
    /// Space left free above the top and below the bottom of the axis.
    pub room: f32,
    /// Stroke width in logical pixels.
    pub stroke: f32,
    pub lines: &'a [Line<'a>],
}

impl Panel<'_> {
    pub fn y(&self, v: f32) -> f32 {
        level(v, self.v_top, self.v_bottom, self.h, self.room)
    }
}

/// The y of a value on a strip `h` pixels high, whose axis goes from `v_bottom` to `v_top` with `room` left free
/// at both ends.
pub fn level(v: f32, v_top: f32, v_bottom: f32, h: u32, room: f32) -> f32 {
    (v_top - v) / (v_top - v_bottom) * (h as f32 - 1.0 - 2.0 * room) + room + 0.5
}

/// Splits reduced points into polylines.
pub fn polylines(pts: &[Pt]) -> impl Iterator<Item = &[Pt]> {
    let mut start = 0;
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < pts.len() {
            i += 1;
            if i == pts.len() || pts[i].new_line {
                let s = &pts[start..i];
                start = i;
                return Some(s);
            }
        }
        None
    })
}

/// Draws one strip into its rows of the image (`w * h * 3` bytes): background, grid lines, then the series. Without
/// `lines` it draws only the background, and `series` can add them later.
pub fn strip(p: &Panel, buf: &mut [u8]) {
    let (w, h) = (p.w as usize, p.h as usize);
    fill(buf, p.bg);
    let gw = p.scale.round().max(1.0) as usize;
    for &x in p.grid_x {
        let x0 = (x.floor().max(0.0) as usize).min(w);
        for row in 0..h {
            for col in x0..(x0 + gw).min(w) {
                let o = (row * w + col) * 3;
                buf[o..o + 3].copy_from_slice(&p.grid);
            }
        }
    }
    series(p, buf);
}

/// Draws a strip's series over what is already in its rows.
pub fn series(p: &Panel, buf: &mut [u8]) {
    for line in p.lines {
        spans(p, line, buf);
    }
}

/// Groups times that are close together: a time within `near` of the one before it joins its group. Each group is
/// given as its first and last time. The times have to be in ascending order.
///
/// These are times of the run and not positions on the plot: positions are rounded again at every move of the
/// chart, so groups would join and split.
pub fn groups(times: &[f64], near: f64) -> Vec<(f64, f64)> {
    let mut groups: Vec<(f64, f64)> = Vec::new();
    for &t in times {
        match groups.last_mut() {
            Some((_, last)) if t - *last <= near => *last = t,
            _ => groups.push((t, t)),
        }
    }
    groups
}

/// Tints these rows of an image `w` pixels wide from `x0` to `x1` with a colour, `share` of it over what is there.
/// It marks errors that are too close together for single lines, and is drawn under the series.
pub fn band(buf: &mut [u8], w: u32, x0: f32, x1: f32, rgb: [u8; 3], share: f32) {
    let w = w as usize;
    let (from, to) = ((x0.floor().max(0.0) as usize).min(w), (x1.floor().max(0.0) as usize + 1).min(w));
    // Calculated once for each of the 256 values that a colour can have there.
    let tinted = rgb.map(|tint| std::array::from_fn::<u8, 256, _>(|is| (is as f32 + (tint as f32 - is as f32) * share).round() as u8));
    for row in buf.chunks_exact_mut(w * 3) {
        for pixel in row[from * 3..to * 3].as_chunks_mut::<3>().0 {
            for (is, tinted) in pixel.iter_mut().zip(&tinted) {
                *is = tinted[*is as usize];
            }
        }
    }
}

pub fn fill(buf: &mut [u8], rgb: [u8; 3]) {
    buf.as_chunks_mut::<3>().0.fill(rgb);
}

/// Draws a vertical line `width` pixels wide over everything in these rows of an image `w` pixels wide. Used for
/// error markers, after the series, so that no series hides one.
pub fn marker(buf: &mut [u8], w: u32, x: f32, width: u32, rgb: [u8; 3]) {
    let w = w as usize;
    let width = (width.max(1) as usize).min(w);
    let x0 = (x.floor().max(0.0) as usize).min(w - width);
    for row in buf.chunks_exact_mut(w * 3) {
        row[x0 * 3..(x0 + width) * 3].as_chunks_mut::<3>().0.fill(rgb);
    }
}

/// Draws a filled dot of radius `r` at (`cx`, `cy`) with a soft edge, in these rows of an image `w` pixels wide.
/// The centre of the first pixel is at (0.5, 0.5). What lies outside the rows is cut off.
pub fn dot(buf: &mut [u8], w: u32, cx: f32, cy: f32, r: f32, rgb: [u8; 3]) {
    let (w, h) = (w as i64, (buf.len() / (w as usize * 3)) as i64);
    for row in ((cy - r - 1.0).floor() as i64).max(0)..((cy + r + 1.0).ceil() as i64).min(h) {
        for col in ((cx - r - 1.0).floor() as i64).max(0)..((cx + r + 1.0).ceil() as i64).min(w) {
            let away = ((col as f32 + 0.5 - cx).powi(2) + (row as f32 + 0.5 - cy).powi(2)).sqrt();
            let cover = (r + 0.5 - away).clamp(0.0, 1.0);
            let o = ((row * w + col) * 3) as usize;
            for (px, colour) in buf[o..o + 3].iter_mut().zip(rgb) {
                *px = (*px as f32 + (colour as f32 - *px as f32) * cover).round() as u8;
            }
        }
    }
}

/// Tints each column of these rows from its row in `tops` downwards: `most` of the colour in the strip's first
/// row, fading to none at the bottom. The tint depends only on the row, so a line that goes up and down makes no
/// stripes. It works row by row, in the order of the image in memory, which is faster than column by column.
fn shade(buf: &mut [u8], h: u32, tops: &[u32], rgb: [u8; 3], most: f32) {
    let first = tops.iter().copied().min().unwrap_or(h);
    for (row, pixels) in (0..h).zip(buf.chunks_exact_mut(tops.len() * 3)).skip(first as usize) {
        let there = (most * 256.0 * (h - row) as f32 / h as f32).round() as u32;
        for (pixel, &top) in pixels.as_chunks_mut::<3>().0.iter_mut().zip(tops) {
            let a = if row < top { 0 } else { there };
            for (is, tint) in pixel.iter_mut().zip(rgb) {
                *is = ((tint as u32 * a + *is as u32 * (256 - a)) >> 8) as u8;
            }
        }
    }
}

/// Draws a series as vertical spans, one per pixel column that the line crosses. Each span goes from the lowest to
/// the highest point of the line in that column, plus half the stroke above and below, with anti-aliased ends.
/// The stroke width also spreads each span sideways. Nothing is drawn further from the data than half a stroke.
///
/// The cost depends on the plot's width and not on the number of rows.
fn spans(p: &Panel, line: &Line, buf: &mut [u8]) {
    const BPP: usize = 3;
    let (w, h) = (p.w, p.h);
    let stroke = p.stroke * p.scale;
    // Sideways coverage of the stroke centred in a column: offsets -spread..=spread.
    let spread = ((stroke - 1.0) / 2.0).ceil().max(0.0) as i32;
    let cov_x: Vec<f32> = (-spread..=spread)
        .map(|d| {
            let (a, b) = (0.5 - stroke / 2.0, 0.5 + stroke / 2.0);
            (b.min(d as f32 + 1.0) - a.max(d as f32)).clamp(0.0, 1.0)
        })
        .collect();
    let half = stroke / 2.0;
    // The line's extent in each column, filled one polyline at a time.
    let mut lo = vec![f32::INFINITY; w as usize];
    let mut hi = vec![f32::NEG_INFINITY; w as usize];
    let mut put = |c: i64, y0: f32, y1: f32| {
        if c >= 0 && (c as u32) < w {
            let c = c as usize;
            lo[c] = lo[c].min(y0.min(y1));
            hi[c] = hi[c].max(y0.max(y1));
        }
    };
    for seg in polylines(line.pts) {
        let mut prev: Option<(f32, f32)> = None;
        for pt in seg {
            let (x, y) = (pt.x, p.y(pt.v));
            match prev {
                Some((px, py)) if x > px => {
                    // Every column that the segment crosses gets the y range covered there.
                    let (c0, c1) = (px.floor() as i64, x.floor() as i64);
                    let dx = x - px;
                    for c in c0.max(-1)..=c1.min(w as i64) {
                        let at = |xx: f32| py + (y - py) * ((xx - px) / dx).clamp(0.0, 1.0);
                        put(c, at(c as f32), at(c as f32 + 1.0));
                    }
                }
                // The line's first reading, or one with the same time as the reading before it. At the very end of the
                // view it is on the last column.
                _ => put((x.floor() as i64).min(w as i64 - 1), y, y),
            }
            prev = Some((x, y));
        }
    }
    let [r, g, b] = line.rgb.map(u32::from);
    let blend = |px: &mut [u8], a: u32| {
        // `a` is the coverage, 0..=256.
        px[0] = ((r * a + px[0] as u32 * (256 - a)) >> 8) as u8;
        px[1] = ((g * a + px[1] as u32 * (256 - a)) >> 8) as u8;
        px[2] = ((b * a + px[2] as u32 * (256 - a)) >> 8) as u8;
    };
    let hf = h as f32;
    if line.shade > 0.0 {
        // From the first row that the line covers fully, so that its upper edge stays soft.
        let tops: Vec<u32> = lo.iter().zip(&hi).map(|(lo, hi)| if lo > hi { h } else { ((lo - half).max(0.0).ceil() as u32).min(h) }).collect();
        shade(buf, h, &tops, line.rgb, line.shade);
    }
    for c in 0..w as usize {
        if lo[c] > hi[c] {
            continue;
        }
        let (y0, y1) = ((lo[c] - half).max(0.0), (hi[c] + half).min(hf));
        if y0 >= y1 {
            continue;
        }
        let (r0, r1) = (y0.floor() as u32, (y1.ceil() as u32).min(h));
        for row in r0..r1 {
            let cy = (y1.min(row as f32 + 1.0) - y0.max(row as f32)).clamp(0.0, 1.0);
            for (k, cx) in cov_x.iter().enumerate() {
                let col = c as i64 + k as i64 - spread as i64;
                if col < 0 || col >= w as i64 {
                    continue;
                }
                let a = (cx * cy * 256.0) as u32;
                if a == 0 {
                    continue;
                }
                let o = (row as usize * w as usize + col as usize) * BPP;
                blend(&mut buf[o..o + BPP], a);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BG: [u8; 3] = [10, 10, 10];
    const GRID: [u8; 3] = [40, 40, 40];
    const BLUE: [u8; 3] = [0, 0, 250];
    const RED: [u8; 3] = [250, 0, 0];

    fn drawn(w: u32, h: u32, pts: &[Pt], grid_x: &[f32]) -> Vec<u8> {
        let mut buf = vec![0; (w * h * 3) as usize];
        let panel = Panel { w, h, scale: 1.0, bg: BG, grid: GRID, grid_x, v_top: 10.0, v_bottom: 0.0, room: 0.0, stroke: 1.5, lines: &[Line { rgb: BLUE, shade: 0.0, pts }] };
        strip(&panel, &mut buf);
        buf
    }

    fn at(buf: &[u8], w: u32, x: u32, y: u32) -> [u8; 3] {
        let o = ((y * w + x) * 3) as usize;
        [buf[o], buf[o + 1], buf[o + 2]]
    }

    /// The rows of column `x` that the series was drawn on, by their blue.
    fn blue_rows(buf: &[u8], w: u32, h: u32, x: u32) -> Vec<u32> {
        (0..h).filter(|&y| at(buf, w, x, y)[2] > 120).collect()
    }

    #[test]
    fn a_reading_at_the_very_end_of_the_view_is_drawn() {
        // The last reading before a crash, after a pause: no line leads to it.
        let (w, h) = (20, 10);
        let buf = drawn(w, h, &[Pt { x: 5.0, v: 5.0, new_line: true }, Pt { x: 20.0, v: 5.0, new_line: true }], &[]);
        assert!(!blue_rows(&buf, w, h, 19).is_empty() && blue_rows(&buf, w, h, 12).is_empty());
    }

    #[test]
    fn of_two_readings_at_the_same_time_both_are_drawn() {
        // An upright line from the one value to the other, in the middle of the view and at its very end.
        let (w, h) = (20, 11);
        let pts = |x: f32| [Pt { x: x - 4.0, v: 2.0, new_line: true }, Pt { x, v: 2.0, new_line: false }, Pt { x, v: 8.0, new_line: false }];
        assert_eq!(blue_rows(&drawn(w, h, &pts(10.5), &[]), w, h, 10), [2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(blue_rows(&drawn(w, h, &pts(20.0), &[]), w, h, 19), [2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn a_dot_is_round_soft_at_its_edge_and_stays_in_its_rows() {
        let (w, h) = (20, 10);
        let mut buf = vec![10u8; (w * h * 3) as usize];
        dot(&mut buf, w, 8.5, 4.5, 3.0, BLUE);
        // The centre and two pixels to each side have the full colour, three away half of it, four away none.
        assert_eq!((at(&buf, w, 8, 4), at(&buf, w, 6, 4), at(&buf, w, 10, 4), at(&buf, w, 8, 2), at(&buf, w, 8, 6)), (BLUE, BLUE, BLUE, BLUE, BLUE));
        assert_eq!((at(&buf, w, 5, 4), at(&buf, w, 11, 4), at(&buf, w, 8, 1), at(&buf, w, 8, 7)), ([5, 5, 130], [5, 5, 130], [5, 5, 130], [5, 5, 130]));
        assert_eq!((at(&buf, w, 4, 4), at(&buf, w, 12, 4)), (BG, BG));
        // Round: the corner of the square around it is unchanged.
        assert_eq!(at(&buf, w, 5, 1), BG);
        // Moved by a quarter of a pixel, its edges change by a quarter of the colour, so it moves smoothly.
        let mut moved = vec![10u8; (w * h * 3) as usize];
        dot(&mut moved, w, 8.75, 4.5, 3.0, BLUE);
        assert_eq!((at(&moved, w, 5, 4), at(&moved, w, 11, 4), at(&moved, w, 12, 4)), ([8, 8, 70], [3, 3, 190], BG));
        // At the edge of its rows it is cut off, and nothing is written outside them.
        let mut low = vec![10u8; (w * h * 3) as usize];
        dot(&mut low, w, 19.5, 9.5, 3.0, BLUE);
        assert_eq!((at(&low, w, 19, 9), at(&low, w, 17, 9), at(&low, w, 0, 9)), (BLUE, BLUE, BG));
    }

    #[test]
    fn polylines_split_on_new_line() {
        let pt = |x: f32, n: bool| Pt { x, v: 0.0, new_line: n };
        let pts = [pt(0.0, true), pt(1.0, false), pt(2.0, true), pt(3.0, true), pt(4.0, false)];
        let lens: Vec<usize> = polylines(&pts).map(|s| s.len()).collect();
        assert_eq!(lens, vec![2, 1, 2]);
    }

    #[test]
    fn a_series_is_drawn_where_its_values_are_and_nowhere_else() {
        // Flat at 5 of 0..10 from x = 10 to x = 60, on 101 rows: row 50.
        let pts = [Pt { x: 10.5, v: 5.0, new_line: true }, Pt { x: 60.5, v: 5.0, new_line: false }];
        let buf = drawn(100, 101, &pts, &[]);
        assert_eq!(blue_rows(&buf, 100, 101, 30), [50], "one row and a half thick, centred on the value");
        assert!(blue_rows(&buf, 100, 101, 5).is_empty() && blue_rows(&buf, 100, 101, 70).is_empty(), "nothing before or after the data");
        assert_eq!(at(&buf, 100, 5, 5), BG);
    }

    #[test]
    fn the_shade_under_a_series_is_the_same_along_a_row_and_ends_with_the_data() {
        // On 101 rows of 0..10: at 9, row 10, from x = 10 to x = 40, and then at 5, row 50, to x = 70.
        let pts = [Pt { x: 10.5, v: 9.0, new_line: true }, Pt { x: 40.5, v: 9.0, new_line: false }, Pt { x: 40.5, v: 5.0, new_line: false }, Pt { x: 70.5, v: 5.0, new_line: false }];
        let mut buf = vec![0; 100 * 101 * 3];
        strip(&Panel { w: 100, h: 101, scale: 1.0, bg: BG, grid: GRID, grid_x: &[], v_top: 10.0, v_bottom: 0.0, room: 0.0, stroke: 1.5, lines: &[Line { rgb: BLUE, shade: 0.25, pts: &pts }] }, &mut buf);
        let plain = drawn(100, 101, &pts, &[]);
        for (x, line) in [(20, 10), (60, 50)] {
            assert!((0..=line).all(|y| at(&buf, 100, x, y) == at(&plain, 100, x, y)), "down to its middle the line is as it is without a shade");
        }
        assert!((52..101).all(|y| at(&buf, 100, 20, y) == at(&buf, 100, 60, y)), "a row has one tint, under the high part of the line and under the low one");
        let share = |y: u32| (at(&buf, 100, 20, y)[2] as f32 - BG[2] as f32) / (BLUE[2] as f32 - BG[2] as f32);
        for y in 13..101 {
            assert!((share(y) - 0.25 * (101 - y) as f32 / 101.0).abs() < 0.01, "a quarter of the colour at the top and none at the bottom, in even steps: {} in row {y}", share(y));
        }
        assert_eq!((at(&buf, 100, 60, 30), at(&buf, 100, 5, 75), at(&buf, 100, 80, 75)), (BG, BG, BG), "nothing above the line, before the data or after it");
    }

    #[test]
    fn there_is_room_above_the_highest_value_and_below_the_lowest() {
        let panel = Panel { w: 100, h: 101, scale: 1.0, bg: BG, grid: GRID, grid_x: &[], v_top: 10.0, v_bottom: 0.0, room: 5.0, stroke: 1.5, lines: &[] };
        assert_eq!([10.0, 5.0, 0.0].map(|v| panel.y(v)), [5.5, 50.5, 95.5]);
    }

    #[test]
    fn a_spike_of_one_column_reaches_its_value() {
        // `reduce` gives a column with a spike as its lowest and its highest value at the same x.
        let pts = [Pt { x: 0.5, v: 1.0, new_line: true }, Pt { x: 40.5, v: 1.0, new_line: false }, Pt { x: 40.5, v: 9.0, new_line: false }, Pt { x: 41.5, v: 1.0, new_line: false }, Pt { x: 99.5, v: 1.0, new_line: false }];
        let buf = drawn(100, 101, &pts, &[]);
        let rows = blue_rows(&buf, 100, 101, 40);
        assert_eq!((rows.first(), rows.last()), (Some(&10), Some(&90)), "from the value 9 down to the value 1");
        assert_eq!(blue_rows(&buf, 100, 101, 20), [90]);
    }

    #[test]
    fn a_new_line_is_not_joined_to_the_one_before() {
        let pts = [Pt { x: 0.5, v: 5.0, new_line: true }, Pt { x: 20.5, v: 5.0, new_line: false }, Pt { x: 60.5, v: 5.0, new_line: true }, Pt { x: 99.5, v: 5.0, new_line: false }];
        let buf = drawn(100, 101, &pts, &[]);
        assert!(!blue_rows(&buf, 100, 101, 10).is_empty() && !blue_rows(&buf, 100, 101, 80).is_empty());
        assert!(blue_rows(&buf, 100, 101, 40).is_empty(), "the pause stays empty");
    }

    #[test]
    fn a_series_is_over_the_grid() {
        let pts = [Pt { x: 0.5, v: 5.0, new_line: true }, Pt { x: 99.5, v: 5.0, new_line: false }];
        let buf = drawn(100, 101, &pts, &[30.0]);
        assert_eq!((at(&buf, 100, 30, 50), at(&buf, 100, 31, 50), at(&buf, 100, 30, 5)), (BLUE, BLUE, GRID));
    }

    #[test]
    fn a_marker_is_over_the_grid_and_the_series() {
        let pts = [Pt { x: 0.5, v: 5.0, new_line: true }, Pt { x: 99.5, v: 5.0, new_line: false }];
        let mut buf = drawn(100, 101, &pts, &[30.0]);
        assert_eq!(at(&buf, 100, 30, 5), GRID);
        marker(&mut buf, 100, 30.7, 1, RED);
        marker(&mut buf, 100, 250.0, 2, RED);
        for y in 0..101 {
            assert_eq!(at(&buf, 100, 30, y), RED, "row {y}");
            assert_eq!((at(&buf, 100, 98, y), at(&buf, 100, 99, y)), (RED, RED), "a marker past the edge is drawn at the edge");
        }
        assert_eq!(blue_rows(&buf, 100, 101, 31), [50], "the column beside it is untouched");
    }

    #[test]
    fn errors_that_crowd_are_one_group() {
        assert_eq!(groups(&[], 4.0), []);
        assert_eq!(groups(&[10.0, 30.0], 4.0), [(10.0, 10.0), (30.0, 30.0)]);
        // Each within 4 of the one before: one group, however long. The next is 5 away.
        assert_eq!(groups(&[10.0, 13.0, 17.0, 22.0, 25.5], 4.0), [(10.0, 17.0), (22.0, 25.5)]);
    }

    #[test]
    fn a_band_tints_what_is_there_and_the_series_goes_over_it() {
        // A level line at 5 of 10 on a strip 100 wide: row 50.
        let pts = [Pt { x: 0.0, v: 5.0, new_line: true }, Pt { x: 100.0, v: 5.0, new_line: false }];
        let mut buf = vec![0; 100 * 101 * 3];
        let ground = Panel { w: 100, h: 101, scale: 1.0, bg: BG, grid: GRID, grid_x: &[40.0], v_top: 10.0, v_bottom: 0.0, room: 0.0, stroke: 1.5, lines: &[] };
        strip(&ground, &mut buf);
        band(&mut buf, 100, 30.2, 59.9, RED, 0.5);
        series(&Panel { lines: &[Line { rgb: BLUE, shade: 0.0, pts: &pts }], ..ground }, &mut buf);
        // Half of the red over the background and over the grid line, from column 30 to column 59.
        assert_eq!((at(&buf, 100, 29, 10), at(&buf, 100, 30, 10), at(&buf, 100, 59, 10), at(&buf, 100, 60, 10)), (BG, [130, 5, 5], [130, 5, 5], BG));
        assert_eq!(at(&buf, 100, 40, 10), [145, 20, 20]);
        // The series is as blue inside the band as outside it.
        assert_eq!((at(&buf, 100, 45, 50), at(&buf, 100, 80, 50)), (BLUE, BLUE));
        // A band past the edges stays inside the image.
        band(&mut buf, 100, -20.0, 500.0, RED, 1.0);
        assert_eq!((at(&buf, 100, 0, 0), at(&buf, 100, 99, 100)), (RED, RED));
    }
}

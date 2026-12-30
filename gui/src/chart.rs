//! The chart of a run: one strip for each load's speed and each reading of the card, over the run's time, with
//! a line at every error.
//!
//! Every strip has its own value axis, since the readings have different units. Rust draws all strips into one
//! image (draw.rs). The texts, the crosshair and the readings under it are Slint elements, so moving the pointer
//! doesn't redraw the image.
//!
//! An axis goes from zero to a round number above the highest reading of the test (`axis_from_zero`), whatever
//! stretch of time is shown. It changes only when a reading is too high for it. While a test runs it then
//! glides to its new top (`Top`).
//!
//! The chart begins where the test does. Readings from before that, while the loads are prepared, aren't drawn.
//! Until then the strips are empty and show the test's first minute, so nothing else on the chart changes when
//! the lines begin.
//!
//! While the test runs, the chart shows its last minute and moves along with it (`Stretch`). Once the test has
//! ended, all of it is shown.
//!
//! Readings come three to four times a second. To move evenly between them, the chart of a running test is
//! drawn about thirty times a second, up to a moment half a second behind the engine's clock (`drawn_up_to`).
//! The next reading has arrived by then, so each line ends on the straight line towards it, with a dot at its end.

use crate::draw::{self, Line, Panel};
use crate::reduce::{axis_from_zero, nearest_row, reduce, time_ticks, Pt, View};
use crate::view::{readings, set_rows, Kind};
use crate::{AppWindow, Chart, Readout, Strip, Tick};
use slint::{Color, ComponentHandle, Image, ModelRc, Rgb8Pixel, SharedPixelBuffer, SharedString, VecModel};
use std::rc::Rc;
use std::time::{Duration, Instant};
use mogaki::clocks::Clock;
use mogaki::run::{Mark, Column, LoadState, Run};
use mogaki::test::Load;
use mogaki::text::{clock, thousands};

// The colours of `Theme` in ui/app.slint.
const SURFACE: [u8; 3] = [0x17, 0x16, 0x15];
const ERROR: [u8; 3] = [0xff, 0x6b, 0x70];
// Colours of the chart only. A strip's background is a little darker than the window.
const PLOT: [u8; 3] = [0x12, 0x12, 0x12];
const GRID: [u8; 3] = [0x21, 0x21, 0x20];
// The lines: one colour for the loads' speeds, one for the clocks, one for power and temperature.
const SPEED: [u8; 3] = [0x4c, 0xc4, 0xcf];
const CLOCK: [u8; 3] = [0x6f, 0x9d, 0xff];
const CARD: [u8; 3] = [0x4f, 0xd6, 0xa5];
/// How much of a line's colour the area under it has at the strip's top. It fades towards the bottom.
const SHADE: f32 = 0.38;

/// Width of a series' line, in logical pixels.
const STROKE: f32 = 1.5;
/// Space between two strips, in logical pixels.
const GAP: f32 = 6.0;
/// Time labels are at least this far apart, in logical pixels.
const TICK_GAP: f32 = 80.0;
/// A running test is drawn up to this many seconds behind the engine's clock. It has to be longer than the time
/// between two readings.
const DELAY: f64 = 0.5;
/// How far a moving stretch extends past the lines' ends, as a part of its length: room for the dots.
const LEAD: f64 = 0.02;
/// The radius of the dot at the end of a running test's line, in logical pixels.
const DOT: f32 = 3.0;
/// Space left free above the top of a strip's axis and below its zero, in logical pixels: room for the dots.
/// On a low strip it is a sixth of the height.
const ROOM: f32 = 5.0;
/// A moving chart is redrawn once it has moved by this much of a physical pixel.
const STEP: f64 = 0.25;
/// How long the axis of a running test takes to reach a new top, in seconds. No longer than `DELAY`, so that the
/// axis has made room for a new highest reading when the line gets there.
const GLIDE: f64 = 0.5;
/// How much of a running test the chart shows by default, in seconds: the first minute, then the last.
/// `STRESS_GUI_LIVE_SPAN` sets another length.
const LIVE_SPAN: f64 = 60.0;
/// The shortest stretch that can be zoomed in to, in seconds: fifteen to twenty readings.
const MIN_SPAN: f64 = 5.0;
/// Longer than this without a reading, in seconds, is a pause. No line is drawn across it.
const PAUSE: f64 = 2.0;
/// Errors closer together than this, in logical pixels, are drawn as one band. Single lines would cover the
/// readings when a test that goes on after errors has many a second.
const CROWD: f32 = 4.0;
/// How much of the error colour the band has.
const BAND: f32 = 0.4;
/// How close to an error's marker the pointer has to be for the crosshair to snap to it, in logical pixels.
const SNAP: f32 = 4.0;
/// A strip's axis is fitted to the readings from this many seconds after the test began, since a card takes
/// about a second to come up from its idle clock. A running test is charted from its first such reading.
const SETTLE: f64 = 2.0;

/// Whether the column is a load's speed rather than a reading of the card.
fn is_speed(column: Column) -> bool {
    matches!(column, Column::XbarSpeed | Column::SysSpeed | Column::VideoSpeed | Column::CoreSpeed)
}

fn ink(column: Column) -> [u8; 3] {
    match column {
        column if is_speed(column) => SPEED,
        Column::Core | Column::Mem | Column::Video | Column::XbarClock | Column::SysClock => CLOCK,
        _ => CARD,
    }
}

fn colour([r, g, b]: [u8; 3]) -> Color {
    Color::from_rgb_u8(r, g, b)
}

/// The strip of a load's speed.
fn speed(load: Load) -> Kind {
    let column = match load {
        Load::Xbar => Column::XbarSpeed,
        Load::Sys => Column::SysSpeed,
        Load::Video => Column::VideoSpeed,
        Load::Core => Column::CoreSpeed,
    };
    Kind { column, title: load.name(), unit: load.speed_unit(), decimals: load.speed_decimals() }
}

/// A strip as it was last drawn, in physical pixels.
struct Drawn {
    kind: Kind,
    top: u32,
    height: u32,
    /// The value at the top of its axis. The bottom is zero.
    v_top: f32,
    /// Free space above the top of the axis and below zero.
    room: f32,
}

/// What the chart keeps about the run's readings. It is updated as they come, so that drawing doesn't have to go
/// through all of a long run thirty times a second.
#[derive(Default)]
struct Known {
    /// How many of the run's readings have been processed.
    seen: usize,
    /// The readings that follow a pause, by index.
    breaks: Vec<usize>,
    /// Whether a column has any value since the test began, by `Column`.
    has: [bool; Column::ALL.len()],
    /// The highest value of a column during the test, without the first `SETTLE` seconds. The axes are made for it.
    high: [Option<f32>; Column::ALL.len()],
    /// The first speed of a load since the test began, and its time.
    first_speed: [Option<(f64, f32)>; Column::ALL.len()],
}

impl Known {
    /// A load's first speed, and its time. That speed is an average since the test began, so the load's line has it
    /// from there. None if it came at once or much later.
    fn speed_from_the_start(&self, run: &Run, column: Column) -> Option<(f64, f32)> {
        let began = run.test_began?;
        self.first_speed[column as usize].filter(|&(t, _)| t > began && t - began <= PAUSE)
    }

    /// The column's value at this reading, as charted.
    fn value(&self, run: &Run, column: Column, row: usize) -> f32 {
        match self.speed_from_the_start(run, column) {
            Some((first, speed)) if run.series.t[row] < first => speed,
            _ => run.series.column(column)[row],
        }
    }

    /// Where the column's line is at `t`: between the readings on either side, or at this reading's value if no
    /// line goes on from it.
    fn on_the_line(&self, run: &Run, column: Column, row: usize, t: f64) -> f32 {
        let time = &run.series.t;
        let after = time.partition_point(|&x| x <= t);
        if after > 0 && after < time.len() && self.breaks.binary_search(&after).is_err() {
            let (from, to) = (self.value(run, column, after - 1), self.value(run, column, after));
            if !from.is_nan() && !to.is_nan() {
                return from + (to - from) * ((t - time[after - 1]) / (time[after] - time[after - 1])) as f32;
            }
        }
        self.value(run, column, row)
    }

    /// The strips of this run: its loads' speeds, then the card's readings that belong to its test, in the order
    /// they have above the chart (`view::readings`). None for a run that ended before its test began.
    ///
    /// A strip without values is shown as long as values can still come, so the strips keep their places from
    /// before the test until its end.
    fn kinds(&self, run: &Run) -> Vec<Kind> {
        let live = !run.ended();
        if !live && !charted(run) {
            return Vec::new();
        }
        let has = |kind: &Kind| self.has[kind.column as usize];
        let loads = run.loads.iter().filter(|row| has(&speed(row.load)) || (live && !matches!(row.state, LoadState::LeftOut(_)))).map(|row| speed(row.load));
        loads.chain(readings(run).into_iter().filter(|kind| has(kind) || (live && run.no_sensors.is_none()))).collect()
    }

    /// Processes the readings that have come since the last call.
    fn keep_up(&mut self, run: &Run) {
        let series = &run.series;
        if series.len() < self.seen {
            *self = Known::default();
        }
        for i in self.seen.max(1)..series.len() {
            if series.t[i] - series.t[i - 1] > PAUSE {
                self.breaks.push(i);
            }
        }
        // A reading from after the test comes after the line that ends the test, so `test_ended` is known by then.
        let tested = |t: f64| run.test_began.is_some_and(|began| t >= began + SETTLE) && run.test_ended.is_none_or(|ended| t <= ended);
        for column in Column::ALL {
            let (has, high) = (&mut self.has[column as usize], &mut self.high[column as usize]);
            for (&value, &t) in series.column(column)[self.seen..].iter().zip(&series.t[self.seen..]).filter(|(value, _)| !value.is_nan()) {
                if run.test_began.is_none_or(|began| t < began) {
                    continue;
                }
                *has = true;
                let first = &mut self.first_speed[column as usize];
                if first.is_none() && is_speed(column) {
                    *first = Some((t, value));
                }
                if tested(t) {
                    *high = Some(high.map_or(value, |high| high.max(value)));
                }
            }
        }
        self.seen = series.len();
    }
}

/// The top of a strip's axis, which may be moving from one value to another.
#[derive(Clone, Copy)]
struct Top {
    from: f64,
    to: f64,
    since: Instant,
}

impl Top {
    fn at(&self, now: Instant) -> f64 {
        glide(self.from, self.to, now.saturating_duration_since(self.since).as_secs_f64() / GLIDE)
    }
}

/// The position on the way from `from` to `to` after `part` of the time, starting and ending slowly.
fn glide(from: f64, to: f64, part: f64) -> f64 {
    if part >= 1.0 {
        // `from + (to - from)` isn't always exactly `to`.
        return to;
    }
    let part = part.max(0.0);
    from + (to - from) * part * part * (3.0 - 2.0 * part)
}

/// What a drawing depends on. If none of it has changed, the run doesn't have to be drawn again.
#[derive(Clone, Copy, PartialEq)]
struct Stage {
    readings: usize,
    marks: usize,
    loads: usize,
    /// Loads that were left out. They have no strip.
    left_out: usize,
    no_sensors: bool,
    /// Which of the two clocks are measured. The engine's first line says it, and each has a strip.
    clocks: [bool; Clock::ALL.len()],
    test_began: bool,
    ended: bool,
}

impl Stage {
    fn of(run: &Run) -> Stage {
        Stage {
            // Readings don't change the drawing until the run is charted.
            readings: if charted(run) { run.series.len() } else { 0 },
            marks: run.marks.len(),
            loads: run.loads.len(),
            left_out: run.loads.iter().filter(|row| matches!(row.state, LoadState::LeftOut(_))).count(),
            no_sensors: run.no_sensors.is_some(),
            clocks: Clock::ALL.map(|clock| run.clocks.contains(&clock)),
            test_began: run.test_began.is_some(),
            ended: run.ended(),
        }
    }
}

/// Which stretch of time the chart shows.
///
/// By default the last minute of a running test, which moves along with it, or all of a test that has ended. The
/// wheel and dragging choose another stretch. If that reaches the newest reading of a running test it moves
/// along too, otherwise it stays in place.
#[derive(Default)]
struct Stretch {
    /// What the user chose. None for the default.
    chosen: Option<View>,
    /// The chosen stretch moves along with the test, and to its end when it ends.
    following: bool,
}

impl Stretch {
    /// The stretch to draw now. `live_span` is how much of a running test is shown by default, and `tip` the moment
    /// up to which it is drawn. A moving stretch ends a little after that.
    fn shown(&mut self, run: &Run, live_span: f64, tip: f64) -> View {
        let full = whole(run, live_span, tip);
        if run.ended() {
            // One that moved along was last drawn up to `DELAY` before the newest line. It goes on to the test's end.
            let at_the_end = |view| if self.following { moving(view, full.t1) } else { view };
            // A choice of the whole run is the same as the default.
            self.chosen = self.chosen.map(|view| at_the_end(view).clamped(full)).filter(|view| view.span() < full.span() - 1e-9);
            return self.chosen.unwrap_or(full);
        }
        let ahead = |stretch: View| moving(stretch, tip + stretch.span() * LEAD);
        match self.chosen {
            None => ahead(View { t0: full.t0, t1: full.t0 + live_span }),
            Some(view) => {
                let view = if self.following { ahead(view) } else { view.clamped(full) };
                self.chosen = Some(view);
                view
            }
        }
    }

    /// The user chose this stretch. It moves along with a running test if it reaches the lines' ends, or misses
    /// them by no more than a fiftieth of its length or half a second, whichever is longer.
    fn choose(&mut self, view: View, run: &Run, tip: f64) {
        self.chosen = Some(view);
        self.following = !run.ended() && view.t1 >= tip - (view.span() * 0.02).max(0.5);
    }
}

/// The stretch moved to end at `now`, with the same length. Unchanged until `now` is past its end.
fn moving(stretch: View, now: f64) -> View {
    // Returned as it is, since a start computed from the end can differ by a rounding error.
    if now <= stretch.t1 {
        return stretch;
    }
    View { t0: now - stretch.span(), t1: now }
}

pub struct State {
    /// The plots' width and height in logical pixels.
    size: (f32, f32),
    /// How much of a running test is shown by default, in seconds.
    live_span: f64,
    stretch: Stretch,
    /// Where a drag began, moved along with the chart since then, and the stretch that was shown last. None if the
    /// pointer hasn't been pressed.
    drag: Option<(View, View)>,
    /// The pointer's x over the plots, in logical pixels.
    pointer: Option<f32>,

    known: Known,
    /// The top of each column's axis as drawn. None for a column that hasn't been drawn.
    tops: [Option<Top>; Column::ALL.len()],

    /// The offset of the engine's clock from the time since `epoch`: the largest one seen when a line arrived.
    /// Lines arrive late by varying amounts and never early, so the largest offset is the most accurate.
    /// None until a line has arrived.
    epoch: Instant,
    ahead: Option<f64>,
    /// The run's time when the offset was last updated.
    heard: f64,

    // The last drawing.
    stage: Option<Stage>,
    at: Instant,
    /// How long it took.
    cost: Duration,
    /// The moment up to which a running test was drawn, and how many physical pixels a second takes.
    tip: f64,
    px_per_sec: f64,
    /// The lines' ends were in view or still to come, so a later drawing will differ.
    in_motion: bool,
    /// An axis was moving to a new top, so the next drawing will differ.
    gliding: bool,
    drawn: Vec<Drawn>,
    view: View,
    /// When the test began, in seconds since the run's start. Time labels count from here.
    origin: f64,
    scale: f32,
    /// Two images, drawn into in turn, because the window still holds the one it shows.
    buffers: [SharedPixelBuffer<Rgb8Pixel>; 2],
    next: usize,

    strips: Rc<VecModel<Strip>>,
    ticks: Rc<VecModel<Tick>>,
    readout: Rc<VecModel<Readout>>,
}

impl State {
    pub fn new(ui: &AppWindow) -> State {
        let live_span = mogaki::variables::GUI_LIVE_SPAN.number::<f64>();
        let state = State {
            size: (0.0, 0.0),
            live_span: live_span.unwrap_or(LIVE_SPAN),
            stretch: Stretch::default(),
            drag: None,
            pointer: None,
            known: Known::default(),
            tops: [None; Column::ALL.len()],
            epoch: Instant::now(),
            ahead: None,
            heard: f64::NAN,
            stage: None,
            at: Instant::now(),
            cost: Duration::ZERO,
            tip: 0.0,
            px_per_sec: 0.0,
            in_motion: false,
            gliding: false,
            drawn: Vec::new(),
            view: View { t0: 0.0, t1: 1.0 },
            origin: 0.0,
            scale: 0.0,
            buffers: [SharedPixelBuffer::new(1, 1), SharedPixelBuffer::new(1, 1)],
            next: 0,
            strips: Rc::default(),
            ticks: Rc::default(),
            readout: Rc::default(),
        };
        let chart = ui.global::<Chart>();
        chart.set_strips(ModelRc::from(state.strips.clone()));
        chart.set_time_ticks(ModelRc::from(state.ticks.clone()));
        chart.set_readout(ModelRc::from(state.readout.clone()));
        state
    }

    /// Clears the chart before another run or the list of runs is shown. The offset of the engine's clock is kept,
    /// since the test may still be running and be shown again.
    pub fn clear(&mut self, ui: &AppWindow) {
        (self.stretch, self.drag) = (Stretch::default(), None);
        // The pointer can leave the chart while another page covers its place, and nothing would say so.
        self.pointer = None;
        (self.known, self.tops, self.stage) = (Known::default(), [None; Column::ALL.len()], None);
        (self.in_motion, self.gliding) = (false, false);
        self.drawn.clear();
        self.strips.set_vec(Vec::new());
        self.ticks.set_vec(Vec::new());
        self.readout.set_vec(Vec::new());
        let chart = ui.global::<Chart>();
        chart.set_room(false);
        chart.set_charted(false);
        chart.set_plot(Image::default());
        chart.set_hover_on(false);
    }

    /// A test was started. Its engine has a clock of its own.
    pub fn new_engine(&mut self) {
        (self.ahead, self.heard) = (None, f64::NAN);
    }

    /// Updates the offset of the engine's clock when a line has arrived. Called many times a second while a test
    /// runs, whether or not its run is on the screen.
    pub fn hear(&mut self, run: &Run) {
        if run.t != self.heard {
            let ahead = run.t - self.epoch.elapsed().as_secs_f64();
            (self.heard, self.ahead) = (run.t, Some(self.ahead.map_or(ahead, |most| most.max(ahead))));
        }
    }

    /// Redraws the run if something has come from the engine, if the chart has moved on, or if an axis is moving.
    /// Called many times a second while a test runs and is on the screen.
    pub fn update(&mut self, ui: &AppWindow, run: &Run) {
        self.hear(run);
        // Nobody sees a minimised window. The end is drawn all the same, since there may be no update after it.
        if ui.window().is_minimized() && !run.ended() {
            return;
        }
        let news = self.stage != Some(Stage::of(run));
        // Nothing moves in a run that has ended or isn't charted yet.
        if run.ended() || self.drawn.is_empty() {
            if news {
                self.redraw(ui, run);
            }
            return;
        }
        // Drawing takes at most a quarter of this program's time, however large the window is.
        if self.at.elapsed() < self.cost * 4 {
            return;
        }
        let moved = self.in_motion && (self.moment(run) - self.tip) * self.px_per_sec >= STEP;
        if news || moved || self.gliding {
            self.redraw(ui, run);
        }
    }

    /// The moment up to which the lines of a running test are drawn, in seconds since the run's start. The clocks
    /// above the chart use it too (view.rs), so they change their second when the lines' ends reach it.
    pub fn moment(&self, run: &Run) -> f64 {
        drawn_up_to(self.ahead.map(|ahead| self.epoch.elapsed().as_secs_f64() + ahead), run)
    }

    /// The plots have a new size.
    pub fn resized(&mut self, ui: &AppWindow, run: Option<&Run>, width: f32, height: f32) {
        if (width, height) != self.size {
            self.size = (width, height);
            run.into_iter().for_each(|run| self.redraw(ui, run));
        }
    }

    /// Redraws if the window has moved to a screen with another scale, for which Slint has no event.
    pub fn rescaled(&mut self, ui: &AppWindow, run: Option<&Run>) {
        if self.stage.is_some() && ui.window().scale_factor() != self.scale {
            run.into_iter().for_each(|run| self.redraw(ui, run));
        }
    }

    /// Zooms in or out as the wheel is turned by `delta`, keeping the time at the pointer's `x` in place. Returns
    /// false if the chart can't zoom any further that way.
    pub fn zoom(&mut self, ui: &AppWindow, run: Option<&Run>, x: f32, delta: f32) -> bool {
        let Some(run) = run.filter(|_| !self.drawn.is_empty()) else { return false };
        let tip = self.moment(run);
        let full = whole(run, self.live_span, tip);
        let at = (x / self.size.0.max(1.0)).clamp(0.0, 1.0) as f64;
        let shown = self.stretch.shown(run, self.live_span, tip);
        // A running test keeps getting longer, and that small difference isn't something to zoom out to. For a test
        // that has ended, any part that isn't shown is.
        let all = if run.ended() { full.span() - 1e-9 } else { full.span() * 0.98 };
        let further = if delta > 0.0 { shown.span() > MIN_SPAN.min(full.span()) + 1e-6 } else { delta < 0.0 && shown.span() < all };
        if further {
            self.stretch.choose(shown.zoom(at, 2f64.powf(-delta as f64 / 240.0), full, MIN_SPAN), run, tip);
            self.redraw(ui, run);
        }
        further
    }

    /// The pointer was pressed on the plots. Dragging moves the stretch from where it is now.
    pub fn pressed(&mut self) {
        self.drag = (!self.drawn.is_empty()).then_some((self.view, self.view));
    }

    /// The pointer was dragged `dx` from where it was pressed.
    pub fn dragged(&mut self, ui: &AppWindow, run: Option<&Run>, dx: f32) {
        let (Some(run), Some((from, last))) = (run, self.drag) else { return };
        let tip = self.moment(run);
        // The chart of a running test moves along by itself, also while the pointer is held still.
        let shown = self.stretch.shown(run, self.live_span, tip);
        let along = if (shown.span() - last.span()).abs() < 1e-6 { shown.t0 - last.t0 } else { 0.0 };
        let from = View { t0: from.t0 + along, t1: from.t1 + along };
        let view = from.pan(-(dx / self.size.0.max(1.0)) as f64, whole(run, self.live_span, tip));
        if view != self.view {
            self.stretch.choose(view, run, tip);
            self.redraw(ui, run);
        }
        self.drag = Some((from, self.view));
    }

    /// Back to the default stretch.
    pub fn reset(&mut self, ui: &AppWindow, run: Option<&Run>) {
        (self.stretch, self.drag) = (Stretch::default(), None);
        run.into_iter().for_each(|run| self.redraw(ui, run));
    }

    /// Draws the run: the image, the axes' labels, and the crosshair where the pointer is.
    pub fn redraw(&mut self, ui: &AppWindow, run: &Run) {
        self.known.keep_up(run);
        let now = Instant::now();
        (self.stage, self.at, self.cost, self.in_motion, self.gliding) = (Some(Stage::of(run)), now, Duration::ZERO, false, false);
        let kinds = self.known.kinds(run);
        // Not charted yet: the strips are drawn empty.
        let empty = !charted(run);
        let chart = ui.global::<Chart>();
        let scale = ui.window().scale_factor();
        let (width, height) = self.size;
        let (pw, ph) = ((width * scale).round() as u32, (height * scale).round() as u32);
        let (n, gap) = (kinds.len() as u32, (GAP * scale).round() as u32);
        self.scale = scale;
        self.drawn.clear();
        // The chart has its space from the run's start, so nothing on the screen moves when it is first drawn.
        chart.set_room(!run.ended() || n > 0);
        if n == 0 || pw < 2 || ph < n * (gap + 2) {
            // Nothing to chart, or no room for it.
            self.strips.set_vec(Vec::new());
            self.ticks.set_vec(Vec::new());
            self.readout.set_vec(Vec::new());
            chart.set_charted(false);
            chart.set_plot(Image::default());
            chart.set_hover_on(false);
            return;
        }
        chart.set_charted(!empty);
        let strip_h = (ph - gap * (n - 1)) / n;
        let room = (ROOM * scale).min(strip_h as f32 / 6.0);
        let live = !run.ended();
        let tip = self.moment(run);
        // Empty strips show the test's first minute, counted from zero, so the grid and the time labels are already
        // where they will be when the lines begin.
        let view = if empty { View { t0: 0.0, t1: self.live_span } } else { self.stretch.shown(run, self.live_span, tip) };
        (self.tip, self.px_per_sec, self.in_motion) = (tip, pw as f64 / view.span(), !empty && live && tip <= view.t1);
        let origin = if empty { 0.0 } else { run.test_began.unwrap_or(0.0) };
        (self.view, self.origin) = (view, origin);
        // Physical pixels from the plots' left edge.
        let x_of = |t: f64| ((t - view.t0) / view.span() * pw as f64) as f32;

        let ticks = time_ticks(view, origin, width, TICK_GAP);
        let grid_x: Vec<f32> = ticks.iter().map(|&(t, _)| x_of(t)).collect();
        // A label at the right edge would be cut off by the window's edge. Its grid line stays.
        let labelled = ticks.iter().map(|&(t, since)| (x_of(t) / scale, since)).filter(|&(x, _)| x <= width - 24.0);
        set_rows(&self.ticks, labelled.map(|(x, since)| Tick { pos: x, label: elapsed(since, false).into() }).collect());

        let buffer = &mut self.buffers[self.next];
        if (buffer.width(), buffer.height()) != (pw, ph) {
            *buffer = SharedPixelBuffer::new(pw, ph);
        }
        let bytes = buffer.make_mut_bytes();
        draw::fill(bytes, SURFACE);
        let rows = |top: u32, height: u32| (top * pw * 3) as usize..((top + height) * pw * 3) as usize;
        let mut strips = Vec::new();
        // The strips' backgrounds are drawn now, and the series after the errors' bands.
        let mut series = Vec::new();
        for (i, &kind) in kinds.iter().enumerate() {
            let top_px = i as u32 * (strip_h + gap);
            if empty {
                let ground = Panel { w: pw, h: strip_h, scale, bg: PLOT, grid: GRID, grid_x: &grid_x, v_top: 1.0, v_bottom: 0.0, room, stroke: STROKE, lines: &[] };
                draw::strip(&ground, &mut bytes[rows(top_px, strip_h)]);
                strips.push(Strip { title: kind.title.into(), unit: kind.unit.into(), ink: colour(ink(kind.column)), top: top_px as f32 / scale, height: strip_h as f32 / scale, hi: SharedString::new(), lo: SharedString::new() });
                continue;
            }
            let mut reduced = reduce(&run.series.t, run.series.column(kind.column), &self.known.breaks, view, pw);
            if let Some((_, speed)) = self.known.speed_from_the_start(run, kind.column).filter(|&(first, _)| view.t0 < first) {
                begin_at(&mut reduced.pts, x_of(origin), speed);
            }
            // The line of a running test ends at `tip`, with a dot.
            let end = if live && tip <= view.t1 { end_at(&mut reduced.pts, x_of(tip)) } else { None };
            // The axis fits the highest reading of the test, whatever stretch is shown. Without readings from the
            // test it fits the highest in view.
            let axis = axis_from_zero(self.known.high[kind.column as usize].unwrap_or(reduced.max), kind.decimals);
            // The axis of a running test glides to a new top. After the run it is set directly.
            let top = match self.tops[kind.column as usize] {
                Some(top) if live && top.to == axis.hi => top,
                Some(top) if live => Top { from: top.at(now), to: axis.hi, since: now },
                _ => Top { from: axis.hi, to: axis.hi, since: now },
            };
            self.tops[kind.column as usize] = Some(top);
            let v_top = top.at(now);
            self.gliding |= v_top != axis.hi;
            let panel = Panel { w: pw, h: strip_h, scale, bg: PLOT, grid: GRID, grid_x: &grid_x, v_top: v_top as f32, v_bottom: 0.0, room, stroke: STROKE, lines: &[] };
            draw::strip(&panel, &mut bytes[rows(top_px, strip_h)]);
            // A strip with no values in view has no labels. The label shows the top that the axis is moving to.
            let label = |value: f64, decimals: usize| if reduced.min.is_nan() { SharedString::new() } else { thousands(value, decimals).into() };
            strips.push(Strip { title: kind.title.into(), unit: kind.unit.into(), ink: colour(ink(kind.column)), top: top_px as f32 / scale, height: strip_h as f32 / scale, hi: label(axis.hi, axis.decimals), lo: label(0.0, 0) });
            self.drawn.push(Drawn { kind, top: top_px, height: strip_h, v_top: v_top as f32, room });
            series.push((top_px, v_top as f32, reduced.pts, end, ink(kind.column)));
        }
        // The errors, through every strip. In a running test only those that the lines have reached.
        let all_strips = rows(0, n * strip_h + (n - 1) * gap);
        let mut errors: Vec<f64> = run.marks.iter().map(|mark| on_the_chart(mark, run)).filter(|&t| !empty && (view.t0..=view.t1).contains(&t) && (!live || t <= tip)).collect();
        errors.sort_by(f64::total_cmp);
        let groups = draw::groups(&errors, (CROWD * scale) as f64 * view.span() / pw as f64);
        // Where they crowd, a band under the series, so that the readings stay visible.
        for &(first, last) in groups.iter().filter(|(first, last)| first != last) {
            draw::band(&mut bytes[all_strips.clone()], pw, x_of(first), x_of(last), ERROR, BAND);
        }
        for (top_px, v_top, pts, end, rgb) in &series {
            let line = [Line { rgb: *rgb, shade: SHADE, pts }];
            let panel = Panel { w: pw, h: strip_h, scale, bg: PLOT, grid: GRID, grid_x: &grid_x, v_top: *v_top, v_bottom: 0.0, room, stroke: STROKE, lines: &line };
            draw::series(&panel, &mut bytes[rows(*top_px, strip_h)]);
            if let Some((x, value)) = end.filter(|&(x, _)| (0.0..=pw as f32).contains(&x)) {
                draw::dot(&mut bytes[rows(*top_px, strip_h)], pw, x, panel.y(value).clamp(0.0, strip_h as f32), DOT * scale, *rgb);
            }
        }
        // The error lines come last, so that no series hides them: at a single error, and at both ends of a band.
        for &(first, last) in &groups {
            for x in [first, last].into_iter().take(if first == last { 1 } else { 2 }) {
                draw::marker(&mut bytes[all_strips.clone()], pw, x_of(x), scale.round().max(1.0) as u32, ERROR);
            }
        }
        chart.set_plot(Image::from_rgb8(buffer.clone()));
        self.next = 1 - self.next;
        set_rows(&self.strips, strips);
        self.point(ui, Some(run), self.pointer);
        self.cost = self.at.elapsed();
    }

    /// Moves the crosshair to `at`, the pointer's x over the plots, and shows the readings there. None hides it.
    ///
    /// The crosshair snaps to an error's marker near the pointer, or else to the nearest reading. On a moving chart
    /// it would jump from reading to reading, so there it stays at the pointer, but not past the lines' ends, and
    /// only the values shown are those of the nearest reading.
    pub fn point(&mut self, ui: &AppWindow, run: Option<&Run>, at: Option<f32>) {
        self.pointer = at;
        let chart = ui.global::<Chart>();
        let (Some(x), Some(run)) = (at, run) else { return chart.set_hover_on(false) };
        if self.drawn.is_empty() || run.series.is_empty() {
            return chart.set_hover_on(false);
        }
        let (width, view, scale) = (self.size.0, self.view, self.scale);
        // Logical pixels from the plots' left edge.
        let x_of = |t: f64| ((t - view.t0) / view.span()) as f32 * width;
        // Not an error that the lines of a running test haven't reached yet.
        let drawn_to = if run.ended() { f64::INFINITY } else { self.tip };
        let marks = run.marks.iter().map(|mark| (mark, on_the_chart(mark, run))).filter(|(_, t)| (view.t0..=view.t1).contains(t) && *t <= drawn_to);
        let mark = marks.map(|(mark, t)| (mark, t, (x_of(t) - x).abs())).filter(|&(_, _, away)| away <= SNAP).min_by(|a, b| a.2.total_cmp(&b.2)).map(|(mark, t, _)| (mark, t));
        let pointed = view.t0 + (x / width.max(1.0)).clamp(0.0, 1.0) as f64 * view.span();
        let pointed = if self.in_motion { pointed.min(self.tip) } else { pointed };
        // Not a reading from before the test, or one that the lines of a running test haven't reached yet.
        let first = run.series.t.partition_point(|&t| t < run.test_began.unwrap_or(0.0)).min(run.series.len() - 1);
        let last = if run.ended() { run.series.len() - 1 } else { run.series.t.partition_point(|&t| t <= self.tip).saturating_sub(1).max(first) };
        let place = mark.map_or(pointed, |(_, t)| t);
        let row = nearest_row(&run.series.t, &self.known.breaks, place).map(|row| row.clamp(first, last));
        // An error can come long after the last reading. The time between them is like a pause.
        let row = row.filter(|&row| place - run.series.t[row] <= PAUSE);
        // The time that is shown: the reading's, or in a pause and on an error that of the place itself.
        let said = match (mark, row) {
            (Some((_, t)), _) => t,
            (None, Some(row)) => run.series.t[row],
            (None, None) => pointed,
        };
        let t = if mark.is_none() && self.in_motion { pointed } else { said };
        let readings = self.drawn.iter().map(|strip| {
            let (top, ink) = (strip.top as f32 / scale, colour(ink(strip.kind.column)));
            let column = strip.kind.column;
            match row.map(|row| (row, self.known.value(run, column, row))).filter(|(_, value)| !value.is_nan()) {
                Some((row, value)) => {
                    // The dot is on the line. If that is outside the strip's axis, the dot is at the strip's edge.
                    let y = draw::level(self.known.on_the_line(run, column, row, t), strip.v_top, 0.0, strip.height, strip.room).clamp(0.0, strip.height as f32);
                    Readout { top, dot: (strip.top as f32 + y) / scale, value: format!("{} {}", thousands(value as f64, strip.kind.decimals), strip.kind.unit).into(), ink }
                }
                None => Readout { top, dot: -1.0, value: SharedString::new(), ink },
            }
        });
        set_rows(&self.readout, readings.collect());
        // An error's line begins at a whole pixel of the image.
        let px = x_of(t) * scale;
        let hover_x = if mark.is_some() { px.floor() } else { px.round() } / scale;
        chart.set_hover_x(hover_x.clamp(0.0, (width - 1.0).max(0.0)));
        // Zoomed in, tenths are shown, since readings are about a quarter of a second apart.
        chart.set_hover_time(elapsed(said - self.origin, view.span() < 120.0).into());
        chart.set_hover_error(mark.map(|(mark, _)| format!("{}: {}", mark.load.name(), mark.kind.words())).unwrap_or_default().into());
        chart.set_hover_on(true);
    }
}

/// Whether the run has a chart yet: its test has begun and, while it runs, has a reading to fit the axes to.
/// A run whose test never began has none.
fn charted(run: &Run) -> bool {
    let Some(began) = run.test_began else { return false };
    run.ended() || run.series.t.last().is_some_and(|&t| t >= began + SETTLE)
}

/// All of the run that can be charted, in seconds since its start: from the test's beginning to its last reading
/// or error, or to `tip` while it runs. A running test has at least `live_span`, so that its first seconds
/// aren't stretched across the plot.
fn whole(run: &Run, live_span: f64, tip: f64) -> View {
    let t0 = run.test_began.unwrap_or(0.0);
    // What comes after that in the file belongs to the run's end: stopping the loads and waiting for Windows' log.
    let last_seen = run.series.t.last().copied().into_iter().chain(run.marks.iter().map(|mark| mark.t)).fold(t0 + 1.0, f64::max);
    View { t0, t1: if run.ended() { last_seen } else { tip.max(t0 + live_span) } }
}

/// The time at which an error has its line. Wrong data that a load found before the other loads were ready
/// counts too, and is shown at the chart's beginning.
fn on_the_chart(mark: &Mark, run: &Run) -> f64 {
    mark.t.max(run.test_began.unwrap_or(0.0))
}

/// The moment up to which a running test is drawn, in seconds since the run's start: `DELAY` behind the
/// engine's clock. `engine_clock` is an estimate, and None until a line has arrived; then the time of the last
/// line is used. If the engine goes quiet, the moment stops `PAUSE` after its last line.
fn drawn_up_to(engine_clock: Option<f64>, run: &Run) -> f64 {
    let clock = engine_clock.map_or(run.t, |clock| clock.min(run.t + PAUSE));
    (clock - DELAY).max(run.test_began.unwrap_or(0.0))
}

/// Begins a reduced series at `x`, with a level line at `value` to its first point after that. Points before
/// `x` are removed.
fn begin_at(pts: &mut Vec<Pt>, x: f32, value: f32) {
    pts.drain(..pts.partition_point(|pt| pt.x < x));
    if let Some(first) = pts.first_mut() {
        first.new_line = false;
        pts.insert(0, Pt { x, v: value, new_line: true });
    }
}

/// Ends a reduced series at `x`, on the straight line between the points on either side. Returns the x and the
/// value of its last point, or None if it has no points.
fn end_at(pts: &mut Vec<Pt>, x: f32) -> Option<(f32, f32)> {
    let after = pts.partition_point(|pt| pt.x <= x);
    if after < pts.len() {
        let next = pts[after];
        pts.truncate(after);
        // Not across a pause or a missing value: there the series ends at its last reading.
        if let Some(&last) = pts.last().filter(|last| !next.new_line && x > last.x) {
            pts.push(Pt { x, v: last.v + (next.v - last.v) * (x - last.x) / (next.x - last.x), new_line: false });
        }
    }
    pts.last().map(|pt| (pt.x, pt.v))
}

/// Time since the test began, in the window's format: "2:13", or with tenths "2:13.4". Before it began: "-0:05".
fn elapsed(secs: f64, tenths: bool) -> String {
    let tenth_secs = (secs.abs() * if tenths { 10.0 } else { 1.0 }).round() as u64 * if tenths { 1 } else { 10 };
    let sign = if secs < 0.0 && tenth_secs > 0 { "-" } else { "" };
    let whole = clock((tenth_secs / 10) as f64);
    if tenths { format!("{sign}{whole}.{}", tenth_secs % 10) } else { format!("{sign}{whole}") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawn::{self, Drawn};
    use slint::Model;

    #[test]
    fn time_since_the_test_began_reads_like_the_clock_above_the_chart() {
        assert_eq!(elapsed(133.2, false), "2:13");
        assert_eq!(elapsed(4000.0, false), "1:06:40");
        assert_eq!(elapsed(-5.0, false), "-0:05");
        assert_eq!(elapsed(-0.2, false), "0:00");
        assert_eq!(elapsed(133.26, true), "2:13.3");
        assert_eq!(elapsed(59.96, true), "1:00.0");
        assert_eq!(elapsed(-0.26, true), "-0:00.3");
        assert_eq!(elapsed(-0.01, true), "0:00.0");
    }

    #[test]
    fn nothing_is_charted_before_the_test_has_begun() {
        let mut run = Run::default();
        let take = |run: &mut Run, lines: &[&str]| lines.iter().for_each(|line| run.take_line(line));
        take(&mut run, &[
            r#"{"t": 0.0, "type": "run_start", "test": "sys", "loads": ["sys"]}"#,
            r#"{"t": 0.0, "type": "test_start", "loads": ["sys"]}"#,
            r#"{"t": 0.3, "type": "sample", "core": 700}"#,
            r#"{"t": 7.9, "type": "sample", "core": 900}"#,
        ]);
        assert!(!charted(&run), "the load is still being prepared");
        take(&mut run, &[r#"{"t": 8.0, "type": "load_ready", "load": "sys", "info": ""}"#, r#"{"t": 8.2, "type": "sample", "core": 2400}"#]);
        assert!(!charted(&run), "the test has begun, and the card is still coming up from idle");
        take(&mut run, &[r#"{"t": 10.1, "type": "sample", "core": 2800}"#]);
        assert!(charted(&run));
        assert_eq!(whole(&run, 60.0, 9.6), View { t0: 8.0, t1: 68.0 });
        take(&mut run, &[r#"{"t": 98.0, "type": "sample", "core": 2800}"#]);
        assert_eq!(whole(&run, 60.0, 97.5), View { t0: 8.0, t1: 97.5 });
        run.closed();
        assert_eq!(whole(&run, 60.0, 97.5), View { t0: 8.0, t1: 98.0 }, "all of it once it has ended");
    }

    #[test]
    fn the_chart_of_a_run_that_ended_ends_with_what_was_last_seen() {
        // After a driver error the engine waits for Windows to log it, for up to 25 seconds.
        let mut run = a_test();
        reading_at(&mut run, 18.0);
        run.take_line(r#"{"t": 18.2, "type": "test_error", "load": "sys", "kind": "driver_error", "during": "the test", "after_secs": 10.2, "detail": ""}"#);
        run.take_line(r#"{"t": 43.5, "type": "run_end", "result": "error", "load": "sys", "kind": "driver_error", "during": "the test", "after_secs": 10.2}"#);
        assert_eq!(whole(&run, 60.0, 0.0), View { t0: 8.0, t1: 18.2 });
    }

    #[test]
    fn wrong_data_from_before_all_loads_were_ready_is_at_the_chart_s_beginning() {
        let mut run = Run::default();
        for line in [
            r#"{"t": 0.0, "type": "run_start", "test": "combined", "loads": ["xbar", "sys"]}"#,
            r#"{"t": 0.0, "type": "test_start", "loads": ["xbar", "sys"]}"#,
            r#"{"t": 1.0, "type": "load_ready", "load": "xbar", "info": ""}"#,
            r#"{"t": 1.5, "type": "counted", "load": "xbar", "what": ""}"#,
            r#"{"t": 2.0, "type": "load_ready", "load": "sys", "info": ""}"#,
            r#"{"t": 5.0, "type": "counted", "load": "xbar", "what": ""}"#,
        ] {
            run.take_line(line);
        }
        assert_eq!(run.marks.iter().map(|mark| on_the_chart(mark, &run)).collect::<Vec<_>>(), [2.0, 5.0]);
    }

    #[test]
    fn readings_change_nothing_in_the_drawing_until_the_test_is_charted() {
        // A test that wasn't started, and the same once its engine has named it: no reading, nothing to redraw.
        let mut run = Run::of(&mogaki::test::Test::sys());
        let not_started = Stage::of(&run);
        run.take_line(r#"{"t": 0.0, "type": "run_start", "test": "sys", "loads": ["sys"]}"#);
        assert!(Stage::of(&run) == not_started);
        // Readings from before the test and from its first two seconds aren't charted.
        run.take_line(r#"{"t": 0.0, "type": "test_start", "loads": ["sys"]}"#);
        let preparing = Stage::of(&run);
        reading_at(&mut run, 0.3);
        reading_at(&mut run, 0.6);
        assert!(Stage::of(&run) == preparing);
        run.take_line(r#"{"t": 8.0, "type": "load_ready", "load": "sys", "info": ""}"#);
        let begun = Stage::of(&run);
        assert!(begun != preparing, "the test has begun");
        reading_at(&mut run, 9.0);
        assert!(Stage::of(&run) == begun && !charted(&run));
        // From then on every reading changes the drawing.
        reading_at(&mut run, 10.1);
        assert!(charted(&run) && Stage::of(&run) != begun);
        let charted_at = Stage::of(&run);
        reading_at(&mut run, 10.4);
        assert!(Stage::of(&run) != charted_at);
        // The engine can measure another clock than the window expected: its strip comes.
        let mut run = Run::of(&mogaki::test::Test::sys());
        run.take_line(r#"{"t": 0.0, "type": "run_start", "test": "sys", "loads": ["sys"], "clocks": []}"#);
        let without = Stage::of(&run);
        run.take_line(r#"{"t": 0.0, "type": "run_start", "test": "sys", "loads": ["sys"], "clocks": ["sys"]}"#);
        assert!(Stage::of(&run) != without);
        // A load that is left out loses its strip.
        let mut run = Run::of(&mogaki::test::Test::combined());
        let all = Stage::of(&run);
        run.take_line(r#"{"t": 0.1, "type": "load_left_out", "load": "video", "reason": "out_of_memory", "detail": ""}"#);
        assert!(Stage::of(&run) != all);
    }

    /// A test of the SYS load that began 8 seconds into its run.
    fn a_test() -> Run {
        a_test_begun_at(8.0)
    }

    fn a_test_begun_at(t: f64) -> Run {
        let mut run = Run::default();
        run.take_line(r#"{"t": 0.0, "type": "run_start", "test": "sys", "loads": ["sys"]}"#);
        run.take_line(r#"{"t": 0.0, "type": "test_start", "loads": ["sys"]}"#);
        run.take_line(&format!(r#"{{"t": {t}, "type": "load_ready", "load": "sys", "info": ""}}"#));
        run
    }

    fn reading_at(run: &mut Run, t: f64) {
        run.take_line(&format!(r#"{{"t": {t}, "type": "sample", "core": 2800}}"#));
    }

    fn near(a: View, b: View) -> bool {
        (a.t0 - b.t0).abs() < 1e-9 && (a.t1 - b.t1).abs() < 1e-9
    }

    #[test]
    fn a_running_test_is_charted_over_a_minute_that_moves_along() {
        let (run, mut stretch) = (a_test(), Stretch::default());
        // Its first minute, with the lines growing into it.
        assert_eq!(stretch.shown(&run, 60.0, 10.0), View { t0: 8.0, t1: 68.0 });
        assert_eq!(stretch.shown(&run, 60.0, 66.0), View { t0: 8.0, t1: 68.0 });
        // Then the last minute. It ends a fiftieth of a minute after the lines.
        assert!(near(stretch.shown(&run, 60.0, 98.0), View { t0: 39.2, t1: 99.2 }));
        assert!(near(stretch.shown(&run, 60.0, 4000.0), View { t0: 3941.2, t1: 4001.2 }));
        // Once the run has ended: all of the test.
        let mut ended = a_test();
        reading_at(&mut ended, 4000.0);
        ended.closed();
        assert_eq!(stretch.shown(&ended, 60.0, 3999.5), View { t0: 8.0, t1: 4000.0 });
        // The first minute begins exactly where the test did, or the label 0:00 would be lost to rounding:
        // 0.213 + 8 - 8 is a little less than 0.213, and 0.1 + 60 - 60 a little more than 0.1.
        for (began, minute) in [(0.213, 8.0), (0.1, 60.0), (0.3, 8.0), (7.77, 60.0)] {
            assert_eq!(Stretch::default().shown(&a_test_begun_at(began), minute, began + 3.0).t0, began);
        }
    }

    #[test]
    fn a_chosen_stretch_moves_along_only_if_the_lines_end_in_it() {
        let (run, mut stretch) = (a_test(), Stretch::default());
        // Zoomed in on the last twenty seconds: they move along, a fiftieth of their length ahead of the lines.
        stretch.choose(View { t0: 78.0, t1: 98.0 }, &run, 98.0);
        assert!(near(stretch.shown(&run, 60.0, 100.0), View { t0: 80.4, t1: 100.4 }));
        // Dragged back: it stays there.
        stretch.choose(View { t0: 40.0, t1: 60.0 }, &run, 100.0);
        assert_eq!(stretch.shown(&run, 60.0, 110.0), View { t0: 40.0, t1: 60.0 });
        // Zoomed out all the way: all of the test so far, which then moves along at that length.
        stretch.choose(whole(&run, 60.0, 110.0), &run, 110.0);
        assert_eq!(stretch.chosen, Some(View { t0: 8.0, t1: 110.0 }));
        assert!(near(stretch.shown(&run, 60.0, 120.0), View { t0: 20.04, t1: 122.04 }));
        // In the test's first minute a stretch ahead of the lines waits for them.
        let (early, mut ahead) = (a_test(), Stretch::default());
        ahead.choose(View { t0: 10.0, t1: 25.0 }, &early, 12.0);
        assert_eq!(ahead.shown(&early, 60.0, 20.0), View { t0: 10.0, t1: 25.0 });
        assert!(near(ahead.shown(&early, 60.0, 30.0), View { t0: 15.3, t1: 30.3 }));

        // When the test ends, a chosen stretch stays, moved back into the test if it was ahead of its end.
        let mut ended = a_test();
        reading_at(&mut ended, 120.0);
        ended.closed();
        assert!(near(stretch.shown(&ended, 60.0, 0.0), View { t0: 18.0, t1: 120.0 }));
        // One that moved along ends where the test does. The lines were half a second behind it, and an error that
        // ended the test is in that time.
        let (mut failed, mut close) = (a_test(), Stretch::default());
        close.choose(View { t0: 88.0, t1: 98.0 }, &failed, 98.0);
        reading_at(&mut failed, 119.9);
        assert!(near(close.shown(&failed, 60.0, 119.5), View { t0: 109.7, t1: 119.7 }));
        failed.take_line(r#"{"t": 120.0, "type": "test_error", "load": "sys", "kind": "wrong_data", "during": "the test", "after_secs": 112.0, "detail": ""}"#);
        failed.closed();
        assert!(near(close.shown(&failed, 60.0, 119.5), View { t0: 110.0, t1: 120.0 }), "{:?}", close.chosen);
        // One that was dragged back to an earlier time stays there.
        close.choose(View { t0: 40.0, t1: 50.0 }, &failed, 119.5);
        assert_eq!(close.shown(&failed, 60.0, 119.5), View { t0: 40.0, t1: 50.0 });
        // One that is longer than the whole test becomes the default.
        let (mut short, mut long) = (a_test(), Stretch::default());
        long.choose(View { t0: 10.0, t1: 40.0 }, &short, 12.0);
        reading_at(&mut short, 14.5);
        short.closed();
        assert_eq!((long.shown(&short, 60.0, 14.0), long.chosen), (View { t0: 8.0, t1: 14.5 }, None));
    }

    #[test]
    fn a_running_test_is_drawn_up_to_half_a_second_behind_the_engines_clock() {
        let mut run = a_test();
        reading_at(&mut run, 30.0);
        // By the engine's clock. The newest reading is later than the moment.
        assert_eq!(drawn_up_to(Some(30.1), &run), 29.6);
        // Before any line was timed, the time of the last line is used.
        assert_eq!(drawn_up_to(None, &run), 29.5);
        // The engine has gone quiet: the moment stops two seconds after its last line, less `DELAY`.
        assert_eq!(drawn_up_to(Some(45.0), &run), 31.5);
        // Never before the test began.
        let mut young = a_test();
        reading_at(&mut young, 8.2);
        assert_eq!(drawn_up_to(Some(8.3), &young), 8.0);
    }

    /// The run with a reading at each of these times with this speed of the load, and what the chart keeps of it.
    fn with_speeds(mut run: Run, readings: &[(f64, Option<f64>)]) -> (Run, Known) {
        for (t, speed) in readings {
            let speed = speed.map_or(String::new(), |speed| format!(r#", "sys_gbs": {speed}"#));
            run.take_line(&format!(r#"{{"t": {t}, "type": "sample", "watts": {}{speed}}}"#, t * 10.0));
        }
        let mut known = Known::default();
        known.keep_up(&run);
        (run, known)
    }

    #[test]
    fn a_load_has_its_first_speed_from_the_test_s_beginning() {
        // The test begins at 8. A speed from before that doesn't count.
        let mut run = Run::default();
        for line in [
            r#"{"t": 0.0, "type": "run_start", "test": "sys", "loads": ["sys"]}"#,
            r#"{"t": 0.0, "type": "test_start", "loads": ["sys"]}"#,
            r#"{"t": 7.8, "type": "sample", "watts": 40, "sys_gbs": 0.0}"#,
            r#"{"t": 8.0, "type": "load_ready", "load": "sys", "info": ""}"#,
        ] {
            run.take_line(line);
        }
        let (run, known) = with_speeds(run, &[(8.1, None), (8.4, None), (8.7, Some(150.0)), (9.0, Some(151.0))]);
        assert_eq!(known.speed_from_the_start(&run, Column::SysSpeed), Some((8.7, 150.0)));
        assert_eq!([1, 2, 3, 4].map(|row| known.value(&run, Column::SysSpeed, row)), [150.0, 150.0, 150.0, 151.0]);
        // The card's readings are unchanged.
        assert_eq!(known.speed_from_the_start(&run, Column::Watts), None);
        assert_eq!(known.value(&run, Column::Watts, 1), 81.0);
        // A first speed that came much later isn't used for the beginning.
        let (run, known) = with_speeds(a_test(), &[(8.1, None), (9.9, None), (11.0, Some(150.0))]);
        assert!(known.speed_from_the_start(&run, Column::SysSpeed).is_none() && known.value(&run, Column::SysSpeed, 0).is_nan());
        // The same when the readings are processed one by one.
        let (mut run, mut known) = with_speeds(a_test(), &[(8.1, None)]);
        for (t, speed) in [(8.7, 150.0), (9.0, 151.0)] {
            run.take_line(&format!(r#"{{"t": {t}, "type": "sample", "sys_gbs": {speed}}}"#));
            known.keep_up(&run);
        }
        assert_eq!(known.speed_from_the_start(&run, Column::SysSpeed), Some((8.7, 150.0)));
    }

    #[test]
    fn a_line_can_begin_before_its_first_point() {
        let pt = |x: f32, v: f32, new_line: bool| Pt { x, v, new_line };
        let mut pts = vec![pt(-2.0, 0.0, true), pt(9.0, 150.0, true), pt(12.0, 151.0, false)];
        begin_at(&mut pts, 0.0, 150.0);
        assert_eq!(pts.iter().map(|pt| (pt.x, pt.v, pt.new_line)).collect::<Vec<_>>(), [(0.0, 150.0, true), (9.0, 150.0, false), (12.0, 151.0, false)]);
        let mut none = vec![pt(-2.0, 0.0, true)];
        begin_at(&mut none, 0.0, 150.0);
        assert!(none.is_empty(), "nothing to go on to");
    }

    #[test]
    fn a_dot_between_two_readings_is_on_the_line() {
        let (run, known) = with_speeds(a_test(), &[(8.0, None), (9.0, Some(100.0)), (10.0, Some(200.0)), (13.0, Some(300.0)), (14.0, None)]);
        let speed = |row: usize, t: f64| known.on_the_line(&run, Column::SysSpeed, row, t);
        assert_eq!((speed(0, 8.5), speed(1, 9.0), speed(1, 9.25), speed(2, 10.0)), (100.0, 100.0, 125.0, 200.0));
        // No line is drawn across a pause, to a missing value, or after the last reading.
        assert_eq!((speed(2, 11.0), speed(3, 13.5)), (200.0, 300.0));
        assert_eq!(known.on_the_line(&run, Column::Watts, 4, 15.0), 140.0);
    }

    #[test]
    fn a_line_ends_on_the_way_to_the_next_reading() {
        let pt = |x: f32, v: f32, new_line: bool| Pt { x, v, new_line };
        let line = vec![pt(0.0, 10.0, true), pt(10.0, 20.0, false), pt(20.0, 40.0, false)];
        // A quarter of the way from the second reading to the third.
        let mut pts = line.clone();
        assert_eq!(end_at(&mut pts, 12.5), Some((12.5, 25.0)));
        assert_eq!((pts.len(), pts[1].v, pts[2].new_line), (3, 20.0, false));
        // Past the last reading: the line ends there.
        let mut pts = line.clone();
        assert_eq!((end_at(&mut pts, 26.0), pts.len()), (Some((20.0, 40.0)), 3));
        // On a reading.
        let mut pts = line.clone();
        assert_eq!((end_at(&mut pts, 10.0), pts.len()), (Some((10.0, 20.0)), 2));
        // Not across a pause: the line ends at the reading before it.
        let mut pts = vec![pt(0.0, 10.0, true), pt(10.0, 20.0, false), pt(50.0, 40.0, true)];
        assert_eq!((end_at(&mut pts, 30.0), pts.len()), (Some((10.0, 20.0)), 2));
        // Nothing drawn yet.
        let mut pts = line.clone();
        assert_eq!((end_at(&mut pts, -1.0), pts.len()), (None, 0));
        assert_eq!(end_at(&mut Vec::new(), 5.0), None);
    }

    #[test]
    fn a_run_whose_test_never_began_has_no_chart() {
        let mut run = Run::default();
        run.take_line(r#"{"t": 0.0, "type": "run_start", "test": "sys", "loads": ["sys"]}"#);
        run.take_line(r#"{"t": 0.0, "type": "test_start", "loads": ["sys"]}"#);
        run.take_line(r#"{"t": 12.0, "type": "sample", "temp": 40}"#);
        run.closed();
        assert!(!charted(&run));
        // A test that ended before the card had come up is charted anyway.
        let mut short = Run::default();
        short.take_line(r#"{"t": 0.0, "type": "run_start", "test": "sys", "loads": ["sys"]}"#);
        short.take_line(r#"{"t": 0.0, "type": "test_start", "loads": ["sys"]}"#);
        short.take_line(r#"{"t": 3.0, "type": "load_ready", "load": "sys", "info": ""}"#);
        short.take_line(r#"{"t": 3.4, "type": "sample", "temp": 40}"#);
        assert!(!charted(&short));
        short.closed();
        assert!(charted(&short));
        assert_eq!(whole(&short, 60.0, 3.4), View { t0: 3.0, t1: 4.0 });
    }

    #[test]
    fn the_axis_is_made_for_what_was_read_during_the_test() {
        let lines = [
            r#"{"t": 0.0, "type": "run_start", "test": "sys", "loads": ["sys"]}"#,
            r#"{"t": 0.0, "type": "test_start", "loads": ["sys"]}"#,
            r#"{"t": 0.3, "type": "sample", "core": 700}"#,
            r#"{"t": 1.0, "type": "load_ready", "load": "sys", "info": ""}"#,
            r#"{"t": 1.3, "type": "sample", "core": 3100}"#,
            r#"{"t": 3.3, "type": "sample", "core": 2810}"#,
            r#"{"t": 9.3, "type": "sample", "core": 2790}"#,
            r#"{"t": 9.5, "type": "test_end"}"#,
            r#"{"t": 12.0, "type": "sample", "core": 3000}"#,
        ];
        // The clock's overshoot in the test's first two seconds, and what comes after the test, are left out, and so
        // is a missing value.
        let (mut run, mut known) = (Run::default(), Known::default());
        lines.iter().for_each(|line| run.take_line(line));
        known.keep_up(&run);
        assert_eq!((known.high[Column::Core as usize], known.high[Column::Temp as usize]), (Some(2810.0), None));
        assert!(known.has[Column::Core as usize] && !known.has[Column::Temp as usize]);
        // The same when the readings are processed as they come.
        let (mut run, mut known) = (Run::default(), Known::default());
        for line in lines {
            run.take_line(line);
            known.keep_up(&run);
        }
        assert_eq!((known.seen, known.high[Column::Core as usize]), (5, Some(2810.0)));
        // Another run.
        known.keep_up(&a_test());
        assert_eq!((known.seen, known.high[Column::Core as usize]), (0, None));
    }

    #[test]
    fn a_strip_needs_a_reading_from_the_test() {
        // Video had a speed while the loads were getting ready and was left out before the test began.
        let begins = [
            r#"{"t": 0.0, "type": "run_start", "test": "combined", "loads": ["sys", "video"], "clocks": []}"#,
            r#"{"t": 0.0, "type": "test_start", "loads": ["sys", "video"]}"#,
            r#"{"t": 1.0, "type": "sample", "watts": 80, "video_fps": 170.0}"#,
            r#"{"t": 2.0, "type": "load_left_out", "load": "video", "reason": "unavailable", "detail": ""}"#,
            r#"{"t": 3.0, "type": "load_ready", "load": "sys", "info": ""}"#,
        ];
        let reading = r#"{"t": 3.5, "type": "sample", "watts": 300, "sys_gbs": 150.0}"#;
        let strips = |lines: &[&str], ended: bool| {
            let (mut run, mut known) = (Run::default(), Known::default());
            lines.iter().for_each(|line| run.take_line(line));
            if ended {
                run.closed();
            }
            known.keep_up(&run);
            known.kinds(&run).iter().map(|kind| kind.title).collect::<Vec<_>>()
        };
        // While it runs: every strip whose values can still come.
        assert_eq!(strips(&begins, false), ["SYS", "Power", "Temperature"]);
        assert_eq!(strips(&[&begins[..], &[reading]].concat(), true), ["SYS", "Power"]);
        // Cut off before the first reading of its test: no chart.
        assert_eq!(strips(&begins, true), [""; 0]);
    }

    #[test]
    fn an_axis_glides_to_its_new_top() {
        // Half of the way in half of the time, and little of it in the first and the last tenth.
        assert_eq!((glide(60.0, 70.0, 0.0), glide(60.0, 70.0, 0.5), glide(60.0, 70.0, 1.0)), (60.0, 65.0, 70.0));
        assert!(glide(60.0, 70.0, 0.1) < 60.3 && glide(60.0, 70.0, 0.9) > 69.7);
        // It never goes back and never past its target.
        let way: Vec<f64> = (0..=40).map(|i| glide(350.0, 400.0, i as f64 / 20.0)).collect();
        assert!(way.windows(2).all(|pair| pair[1] >= pair[0]) && way.iter().all(|top| (350.0..=400.0).contains(top)));
        // It ends exactly at its target, though 0.1 + (0.7 - 0.1) is a little less than 0.7.
        assert_eq!((glide(0.1, 0.7, 1.0), glide(0.1, 0.7, 7.0), glide(0.1, 0.7, -1.0)), (0.7, 0.7, 0.1));
        let top = Top { from: 60.0, to: 70.0, since: Instant::now() };
        assert_eq!((top.at(top.since), top.at(top.since + Duration::from_millis(250)), top.at(top.since + Duration::from_secs(2))), (60.0, 65.0, 70.0));
    }

    /// A chart 720 wide with the first `secs` seconds of a Core test, which goes on. It shows a minute of it.
    fn a_drawn_chart(secs: u32) -> (Drawn, State, Run) {
        let (window, mut run) = (Drawn::whole(), Run::default());
        drawn::a_test(secs).iter().for_each(|(_, line)| run.take_line(line));
        let mut chart = State::new(&window.ui);
        chart.hear(&run);
        chart.resized(&window.ui, Some(&run), 720.0, 400.0);
        (window, chart, run)
    }

    /// Goes on with the test to `secs`, and with the chart to where it is drawn then.
    fn goes_on_to(secs: u32, window: &Drawn, chart: &mut State, run: &mut Run) {
        let from = run.t;
        drawn::a_test(secs).iter().filter(|(t, _)| *t > from).for_each(|(_, line)| run.take_line(line));
        chart.hear(run);
        chart.redraw(&window.ui, run);
    }

    #[test]
    fn a_minimised_window_draws_no_chart_until_it_is_back_or_the_test_has_ended() {
        let (window, mut chart, mut run) = a_drawn_chart(100);
        let mut goes_on_to = |secs: u32, chart: &mut State| {
            let from = run.t;
            for (_, line) in drawn::a_test(secs).into_iter().filter(|(t, _)| *t > from) {
                run.take_line(&line);
                // A drawing waits for four times as long as the one before it took.
                std::thread::sleep(chart.cost * 4);
                chart.update(&window.ui, &run);
            }
            chart.stage == Some(Stage::of(&run))
        };
        assert!(goes_on_to(102, &mut chart));
        window.ui.window().set_minimized(true);
        let drawn = chart.at;
        assert!(!goes_on_to(110, &mut chart));
        assert_eq!(chart.at, drawn, "nothing was drawn while the window was minimised");
        window.ui.window().set_minimized(false);
        assert!(goes_on_to(111, &mut chart), "the chart is drawn once the window is back");
        // No update follows the test's end, so that is drawn at once.
        window.ui.window().set_minimized(true);
        run.take_line(r#"{"t": 111.5, "type": "run_end", "result": "no_errors", "tested_secs": {"core": 111.0}, "left_out": []}"#);
        chart.update(&window.ui, &run);
        assert!(chart.stage == Some(Stage::of(&run)));
    }

    #[test]
    fn a_drag_goes_on_from_where_a_moving_chart_is() {
        let (window, mut chart, mut run) = a_drawn_chart(100);
        chart.pressed();
        // The button is held for 20 seconds, and the chart moves along. A movement of a second leaves the lines' ends in
        // view, so it goes on moving. The little time that passes while this test runs is allowed for.
        goes_on_to(120, &window, &mut chart, &mut run);
        chart.dragged(&window.ui, Some(&run), 12.0);
        goes_on_to(140, &window, &mut chart, &mut run);
        let shown = chart.view;
        assert!((shown.t1 - 140.7).abs() < 0.5, "{shown:?}");
        // Five seconds from the press take it away from the lines' ends, to five seconds before what is shown now.
        chart.dragged(&window.ui, Some(&run), 60.0);
        assert!((shown.t0 - 5.0 - chart.view.t0).abs() < 0.5, "from {shown:?} to {:?}", chart.view);
        let (from, held) = (chart.view, chart.view.t0 as f32);
        goes_on_to(150, &window, &mut chart, &mut run);
        assert_eq!(chart.view, from, "it stays there");
        // Dragged past the test's beginning it stops, until the pointer has come back to that place.
        chart.dragged(&window.ui, Some(&run), 60.0 + (held + 30.0) * 12.0);
        assert_eq!(chart.view.t0, 0.0);
        chart.dragged(&window.ui, Some(&run), 60.0 + (held + 10.0) * 12.0);
        assert_eq!(chart.view.t0, 0.0);
        chart.dragged(&window.ui, Some(&run), 60.0 + (held - 10.0) * 12.0);
        assert!((chart.view.t0 - 10.0).abs() < 1e-3, "{:?}", chart.view);
    }

    #[test]
    fn the_crosshair_does_not_come_along_to_another_run() {
        let (window, mut chart, run) = a_drawn_chart(100);
        let shown = window.ui.global::<Chart>();
        chart.point(&window.ui, Some(&run), Some(300.0));
        assert!(shown.get_hover_on());
        chart.redraw(&window.ui, &run);
        assert!(shown.get_hover_on(), "it stays while the same run is drawn again");
        chart.clear(&window.ui);
        assert!(!shown.get_hover_on());
        chart.redraw(&window.ui, &run);
        assert!(!shown.get_hover_on(), "the pointer may be somewhere else by now");
        chart.point(&window.ui, Some(&run), Some(300.0));
        assert!(shown.get_hover_on());
    }

    #[test]
    fn a_turn_of_the_wheel_that_cannot_zoom_is_not_the_chart_s() {
        // A test of 100 seconds, of which the last minute is shown.
        let (window, mut chart, mut run) = a_drawn_chart(100);
        let turns = |chart: &mut State, run: &Run, delta: f32| (0..100).take_while(|_| chart.zoom(&window.ui, Some(run), 360.0, delta)).count();
        assert_eq!(turns(&mut chart, &run, -60.0), 3, "each a fifth more, up to all of the test");
        assert!((chart.view.span() - 99.5).abs() < 0.5, "{:?}", chart.view);
        // A second later there is no more to zoom out to.
        goes_on_to(101, &window, &mut chart, &mut run);
        assert_eq!(turns(&mut chart, &run, -60.0), 0);
        assert!(turns(&mut chart, &run, 60.0) > 10);
        assert!((chart.view.span() - MIN_SPAN).abs() < 1e-6, "{:?}", chart.view);
        assert_eq!((turns(&mut chart, &run, 60.0), turns(&mut chart, &run, 0.0)), (0, 0));
        // All of a run that has ended is shown from the start.
        run.closed();
        chart.reset(&window.ui, Some(&run));
        assert_eq!(turns(&mut chart, &run, -60.0), 0);
        // Zoomed in by as little as a touchpad sends, it can be zoomed out again to all of the run.
        let all = chart.view;
        assert!(chart.zoom(&window.ui, Some(&run), 100.0, 3.0));
        assert!(chart.view.span() > all.span() * 0.98 && chart.view.span() < all.span(), "{:?} of {all:?}", chart.view);
        assert_eq!(turns(&mut chart, &run, -3.0), 1);
        assert_eq!(chart.view, all);
    }

    #[test]
    fn long_after_the_last_reading_the_crosshair_stays_at_the_pointer() {
        // Readings to 100 s, and an error at 160 s, where the chart ends.
        let (window, mut chart, mut run) = a_drawn_chart(100);
        run.take_line(r#"{"t": 160.0, "type": "test_error", "load": "core", "kind": "driver_error", "during": "the test", "after_secs": 160.0, "detail": ""}"#);
        run.closed();
        chart.redraw(&window.ui, &run);
        let shown = window.ui.global::<Chart>();
        let mut at = |secs: f32| {
            chart.point(&window.ui, Some(&run), Some(secs / 160.0 * 720.0));
            let values = shown.get_readout().iter().filter(|readout| !readout.value.is_empty()).count();
            (shown.get_hover_time().to_string(), values, shown.get_hover_error().to_string())
        };
        assert_eq!(at(50.0), ("0:50".to_string(), 4, String::new()));
        assert_eq!(at(101.0), ("1:40".to_string(), 4, String::new()), "the nearest reading");
        assert_eq!(at(130.0), ("2:10".to_string(), 0, String::new()), "no reading is near");
        assert_eq!(at(160.0), ("2:40".to_string(), 0, "Core: driver error".to_string()));
    }
}

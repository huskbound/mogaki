//! The program's entry point. Without arguments it opens the GUI, whose code is in this folder.
//!
//! With arguments it runs from the command line and opens no window (`mogaki::cli`). The engine and the loads are
//! started that way too: the GUI starts this same file with a test's name and `--lines` for each test (session.rs),
//! and the engine starts it with `load` for each load.
//!
//! The CPU draws the window, so drawing takes nothing from the card under test and continues through a reset of
//! the graphics driver.

#![cfg_attr(windows, windows_subsystem = "windows")]

mod chart;
mod draw;
#[cfg(test)]
mod drawn;
mod list;
mod measurable;
mod reduce;
mod session;
mod shot;
mod view;

use mogaki::run::Run;
use mogaki::test::Test;
use measurable::Measurable;
use session::{Session, Sessions};
use slint::{CloseRequestResponse, ComponentHandle, ModelRc, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant};

slint::include_modules!();

/// How often the screen is updated while a test runs. Each update shows what the engine has printed and moves the
/// chart's lines, the clocks and the spinner on together (`refresh`). Slint's own animations aren't used for
/// them, since they run at the screen's rate and would add drawings of their own.
///
/// At this rate the lines' ends move by less than half a pixel at a time in a window of the usual size, and the
/// spinner by three quarters of one.
const REFRESH: Duration = Duration::from_millis(33);

/// How long the spinner takes for one turn.
const TURN: Duration = Duration::from_secs(2);

/// How often the window's scale is checked. Slint has no event for a change, and the chart depends on it.
const RESCALE: Duration = Duration::from_millis(500);

/// How often the list of runs on the screen is updated from what was read of the runs folder.
const LISTING: Duration = Duration::from_millis(100);

/// The window's size when it opens (`preferred-width` and `preferred-height` in ui/app.slint).
const WIDTH: f32 = 900.0;
const HEIGHT: f32 = 840.0;

/// How long the Start and Stop button ignores clicks after a test has started or ended.
const TOO_SOON: Duration = Duration::from_secs(1);

/// What the window shows under the top row.
enum Screen {
    /// A test's page, by the test's place in the top row. It shows the test's current or last run in this
    /// window, or the test without values if it wasn't started here (`App::not_started`).
    Test(usize),
    /// The history: the list of runs.
    List,
    /// A run that was opened from the history, read from its file.
    Saved(Box<Run>),
    /// The About page.
    About,
}

struct App {
    /// Each test's run in this window. The running one may be off the screen.
    sessions: Sessions,
    /// The run shown on the page of a test that wasn't started here: the test without values.
    not_started: Run,
    /// Which of the XBAR and SYS clocks can be measured on this PC.
    clocks: Measurable,
    screen: Screen,
    /// The chart of the run on the screen.
    chart: chart::State,
    /// The times shown for the test that was started last, while it runs.
    tested: view::Tested,
    list: list::List,
    /// Runs while a test runs.
    refresh: Timer,
    rescale: Timer,
    /// Runs while the list of runs is on the screen.
    listing: Timer,
    /// A run that was chosen in the list and is being read, and the timer that checks for it.
    opening: Option<Receiver<std::io::Result<Box<Run>>>>,
    opened: Timer,
    /// When a test last started or ended (`TOO_SOON`).
    changed: Option<Instant>,
    /// The window was closed while a test ran. The program ends once the test has.
    closing: bool,
}

/// How far the spinner has turned, in turns. It counts from the click on Start by this program's clock, so it
/// moves evenly.
fn turn(session: &Session) -> f32 {
    (session.started.elapsed().as_secs_f64() / TURN.as_secs_f64()).fract() as f32
}

impl App {
    /// The run on the screen, and its chart.
    fn shown(&mut self) -> (&mut chart::State, Option<&Run>) {
        let run = match &self.screen {
            Screen::List | Screen::About => None,
            Screen::Test(test) => Some(self.sessions.of(*test).map_or(&self.not_started, |session| &session.run)),
            Screen::Saved(run) => Some(&**run),
        };
        (&mut self.chart, run)
    }

    /// Shows the run of `screen`, or the test without values if the window hasn't started it.
    fn show_run(&mut self, ui: &AppWindow) {
        self.another_page(ui);
        self.chart.clear(ui);
        ui.global::<About>().set_shown(false);
        ui.global::<Runs>().set_shown(false);
        let shown = ui.global::<Shown>();
        shown.set_saved(matches!(self.screen, Screen::Saved(_)));
        let started = match self.screen {
            Screen::Test(test) if self.sessions.of(test).is_none() => {
                self.not_started = Test::all().get(test).map(|test| Run::of(test).measuring(self.clocks.of(test))).unwrap_or_default();
                false
            }
            _ => true,
        };
        // Only the test that was started last can be running. Its times and its spinner are shown as `refresh` does.
        let live = match self.screen {
            Screen::Test(test) if self.sessions.latest_test() == Some(test) => self.sessions.of(test),
            _ => None,
        };
        let tested = live.map(|session| self.tested.at(&session.run, self.chart.moment(&session.run)));
        shown.set_turn(live.map_or(0.0, turn));
        if let (chart, Some(run)) = self.shown() {
            view::show(ui, run, started, &tested.unwrap_or_else(|| view::counted(run)));
            chart.redraw(ui, run);
        }
    }

    /// Cleans up before another page is shown: stops the page's timers and removes the error messages.
    fn another_page(&mut self, ui: &AppWindow) {
        self.listing.stop();
        self.opened.stop();
        self.opening = None;
        ui.global::<Tests>().set_problem("".into());
        ui.global::<Shot>().set_problem("".into());
    }

    /// Whether a click on the Start and Stop button came so soon after the button changed that it was meant for the
    /// other one. That is the second click of a double click, or a Stop just after the test ended, which would
    /// start the test again and replace its result.
    fn too_soon(&self) -> bool {
        self.changed.is_some_and(|changed| changed.elapsed() < TOO_SOON)
    }

    /// Shows the chosen test's page, unless it is on the screen already.
    fn show_test(&mut self, ui: &AppWindow) {
        let chosen = ui.global::<Tests>().get_chosen().max(0) as usize;
        if !matches!(self.screen, Screen::Test(test) if test == chosen) {
            self.screen = Screen::Test(chosen);
            self.show_run(ui);
        }
    }

    /// Shows the About page. A running test goes on.
    fn show_about(&mut self, ui: &AppWindow) {
        self.screen = Screen::About;
        self.another_page(ui);
        self.chart.clear(ui);
        ui.global::<Runs>().set_shown(false);
        ui.global::<Shown>().set_saved(false);
        ui.global::<About>().set_shown(true);
    }

    /// Shows the history. A running test goes on. The run that was started last here is first in the list.
    fn show_list(&mut self, ui: &AppWindow, app: &Rc<RefCell<App>>) {
        self.screen = Screen::List;
        self.another_page(ui);
        self.chart.clear(ui);
        ui.global::<About>().set_shown(false);
        ui.global::<Runs>().set_shown(true);
        self.list.show(ui, self.sessions.latest().map(|session| &session.run));
        let (app, weak) = (app.clone(), ui.as_weak());
        self.listing.start(TimerMode::Repeated, LISTING, move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut state = app.borrow_mut();
            let App { list, sessions, .. } = &mut *state;
            list.keep_up(&ui, sessions.latest().map(|session| &session.run));
        });
    }
}

fn main() -> std::process::ExitCode {
    // With a test's name or another command, the program ends in here.
    mogaki::cli::command();
    match window() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            let why = format!("The window couldn't be opened: {e}.");
            eprintln!("{why}");
            mogaki::crash::note(&why);
            std::process::ExitCode::FAILURE
        }
    }
}

/// Gives the window the program's icon (gui/build.rs) in the two sizes that Windows shows, in the title bar and
/// the task bar. Slint's own `icon` property takes one picture for both, which Windows would scale and blur.
#[cfg(windows)]
fn with_the_icon() -> Result<(), slint::PlatformError> {
    use slint::winit_030::winit::platform::windows::{IconExtWindows, WindowAttributesExtWindows};
    use slint::winit_030::winit::{dpi::PhysicalSize, window::Icon};
    let given = slint::BackendSelector::new().with_winit_window_attributes_hook(|window| {
        let [title, task_bar] = mogaki::os::icon_sizes().map(|size| Icon::from_resource(1, Some(PhysicalSize::new(size, size))).ok());
        window.with_window_icon(title).with_taskbar_icon(task_bar)
    });
    given.select()
}

fn window() -> Result<(), slint::PlatformError> {
    #[cfg(windows)]
    with_the_icon()?;
    let ui = AppWindow::new()?;
    // After the window is made: that is when the program tells Windows that it is aware of the screen's scale, which
    // has to happen before a driver's library creates a window.
    let clocks = Measurable::ask({
        let weak = ui.as_weak();
        move || {
            let _ = weak.upgrade_in_event_loop(|ui| ui.global::<Tests>().set_no_card(true));
        }
    });
    view::prepare(&ui);
    let tests = ui.global::<Tests>();
    tests.set_all(ModelRc::new(VecModel::from(Test::all().iter().map(|test| TestChoice { title: test.title.into(), apart: test.apart() }).collect::<Vec<_>>())));
    let app = Rc::new(RefCell::new(App {
        sessions: Sessions::default(),
        not_started: Run::default(),
        clocks,
        screen: Screen::Test(0),
        chart: chart::State::new(&ui),
        tested: view::Tested::default(),
        list: list::List::new(&ui),
        refresh: Timer::default(),
        rescale: Timer::default(),
        listing: Timer::default(),
        opening: None,
        opened: Timer::default(),
        changed: None,
        closing: false,
    }));
    wire_chart(&ui, &app);
    shot::wire(&ui);

    tests.on_start({
        let (app, weak) = (app.clone(), ui.as_weak());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let tests = ui.global::<Tests>();
            let all = Test::all();
            let chosen = tests.get_chosen().max(0) as usize;
            let Some(test) = all.get(chosen) else { return };
            let mut state = app.borrow_mut();
            // Only one test at a time: two would load the card at once.
            if state.too_soon() || state.sessions.latest().is_some_and(|session| !session.over) {
                return;
            }
            match Session::start(test, tests.get_stop_on_error(), state.clocks.of(test)) {
                Ok(session) => {
                    state.changed = Some(Instant::now());
                    tests.set_running(true);
                    tests.set_stopping(false);
                    // Replaces the run that the window had of this test.
                    state.sessions.started(chosen, session);
                    state.screen = Screen::Test(chosen);
                    state.chart.new_engine();
                    state.tested = view::Tested::default();
                    state.show_run(&ui);
                    let (app, weak) = (app.clone(), weak.clone());
                    state.refresh.start(TimerMode::Repeated, REFRESH, move || refresh(&app, &weak));
                }
                Err(e) => {
                    // The system's message goes to the terminal, if there is one.
                    eprintln!("The test couldn't be started: {e}.");
                    // The screen stays, and the test keeps its last run.
                    tests.set_problem("The test couldn't be started.".into());
                }
            }
        }
    });

    let runs = ui.global::<Runs>();
    runs.on_list({
        let (app, weak) = (app.clone(), ui.as_weak());
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut state = app.borrow_mut();
                // Nothing to do if the list is on the screen.
                if !matches!(state.screen, Screen::List) {
                    state.show_list(&ui, &app);
                }
            }
        }
    });
    runs.on_open_folder(|| {
        if let Err(e) = mogaki::os::open_folder(&mogaki::engine::runs_folder()) {
            eprintln!("The runs folder couldn't be opened: {e}.");
        }
    });
    ui.global::<About>().set_version(env!("CARGO_PKG_VERSION").into());
    // `repository` in Cargo.toml. The page shows it without the "https://" and opens it with it.
    ui.global::<About>().set_page(env!("CARGO_PKG_REPOSITORY").trim_start_matches("https://").into());
    ui.global::<About>().on_show({
        let (app, weak) = (app.clone(), ui.as_weak());
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut state = app.borrow_mut();
                // Nothing to do if the page is on the screen.
                if !matches!(state.screen, Screen::About) {
                    state.show_about(&ui);
                }
            }
        }
    });
    // A click on a test shows its page.
    tests.on_show({
        let (app, weak) = (app.clone(), ui.as_weak());
        move || {
            if let Some(ui) = weak.upgrade() {
                app.borrow_mut().show_test(&ui);
            }
        }
    });
    runs.on_open({
        let (app, weak) = (app.clone(), ui.as_weak());
        move |row| {
            let Some(ui) = weak.upgrade() else { return };
            let mut state = app.borrow_mut();
            let tests = ui.global::<Tests>();
            match state.list.opens(row.max(0) as usize) {
                // This window's run is shown on its test's page, as after a click on that test's button.
                list::Opens::OwnRun => {
                    let Some(test) = state.sessions.latest_test() else { return };
                    tests.set_chosen(test as i32);
                    state.screen = Screen::Test(test);
                }
                // Only if no other program is writing to the file by now. Reading a long run can take a second or
                // two, so a thread does it and a running test isn't held up.
                list::Opens::File(path) if !mogaki::os::being_written(&path) => {
                    let (sender, read) = channel();
                    std::thread::spawn(move || {
                        let run = Run::from_file(&path).map(Box::new).inspect_err(|e| eprintln!("{} couldn't be read: {e}.", path.display()));
                        let _ = sender.send(run);
                    });
                    state.opening = Some(read);
                    let (app, weak) = (app.clone(), weak.clone());
                    state.opened.start(TimerMode::Repeated, REFRESH, move || opened(&app, &weak));
                    return;
                }
                list::Opens::File(_) | list::Opens::Nothing => return ui.global::<Runs>().set_by_key(false),
            }
            ui.global::<Runs>().set_by_key(false);
            state.show_run(&ui);
        }
    });

    tests.on_stop({
        let (app, weak) = (app.clone(), ui.as_weak());
        move || {
            let mut state = app.borrow_mut();
            if state.too_soon() {
                return;
            }
            if let Some(session) = state.sessions.latest_mut() {
                session.stop();
            }
            if let Some(ui) = weak.upgrade() {
                ui.global::<Tests>().set_stopping(true);
                // If the test was stopped from the history, its page is shown. It is the chosen test.
                state.show_test(&ui);
                if let (_, Some(run)) = state.shown() {
                    ui.global::<Shown>().set_status(view::doing(&ui, run).into());
                }
            }
        }
    });

    ui.window().on_close_requested({
        let app = app.clone();
        move || {
            let mut state = app.borrow_mut();
            match state.sessions.latest_mut() {
                // Stop the test first. The program ends once the run file is complete (see `refresh`).
                Some(session) if !session.over => {
                    session.stop();
                    state.closing = true;
                }
                _ => {
                    let _ = slint::quit_event_loop();
                }
            }
            CloseRequestResponse::HideWindow
        }
    });

    // The window opens on the chosen test, without values.
    app.borrow_mut().show_run(&ui);

    // `STRESS_GUI_OPEN=<run file>`: the window opens on that run, as if opened from the history. That doesn't open a
    // run which is still going on.
    if let Some(path) = mogaki::variables::GUI_OPEN.get_os() {
        let path = Path::new(&path);
        let read = if mogaki::os::being_written(path) { Err("the run is still going on".to_string()) } else { Run::from_file(path).map_err(|e| e.to_string()) };
        match read {
            Ok(run) => {
                let mut state = app.borrow_mut();
                state.screen = Screen::Saved(Box::new(run));
                state.show_run(&ui);
            }
            Err(e) => {
                eprintln!("{} couldn't be read: {e}.", path.display());
                tests.set_problem("The run couldn't be read.".into());
            }
        }
    }

    // `STRESS_GUI_SIZE=1000x700`: the window opens at this size, in logical pixels.
    let size = mogaki::variables::GUI_SIZE.get().and_then(|size| mogaki::variables::size(&size)).map(|(width, height)| slint::LogicalSize::new(width, height));
    if let Some(size) = size {
        ui.window().set_size(size);
    } else if let Some(room) = mogaki::os::room_for_a_window().filter(|room| room.height < HEIGHT) {
        // The window would extend below the lower edge of a small screen.
        ui.window().set_size(slint::LogicalSize::new(WIDTH, room.height));
        ui.window().set_position(slint::PhysicalPosition::new(room.x, room.y));
    }

    // `STRESS_GUI_CLOSE_AFTER=5`: the window closes after that many seconds, as if the user closed it.
    if let Some(secs) = mogaki::variables::GUI_CLOSE_AFTER.number::<f64>() {
        let weak = ui.as_weak();
        Timer::single_shot(Duration::from_secs_f64(secs), move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().dispatch_event(slint::platform::WindowEvent::CloseRequested);
            }
        });
    }

    ui.show()?;
    slint::run_event_loop_until_quit()?;
    // Dropping a session waits for its engine.
    app.borrow_mut().sessions = Sessions::default();
    Ok(())
}

/// Shows the run that was chosen in the list once it has been read. Until then the list stays.
fn opened(app: &Rc<RefCell<App>>, weak: &slint::Weak<AppWindow>) {
    let mut state = app.borrow_mut();
    let Some(ui) = weak.upgrade() else { return };
    match state.opening.as_ref().map(Receiver::try_recv) {
        Some(Err(TryRecvError::Empty)) => {}
        Some(Ok(Ok(run))) => {
            state.screen = Screen::Saved(run);
            state.show_run(&ui);
        }
        _ => {
            state.opened.stop();
            state.opening = None;
            ui.global::<Runs>().set_by_key(false);
            ui.global::<Tests>().set_problem("The run couldn't be read.".into());
        }
    }
}

/// One update of the screen while a test runs. Takes what the engine has printed since the last one and, if the
/// run is on the screen, shows it and moves on the chart's lines, the clocks and the spinner. The window is
/// drawn once afterwards.
fn refresh(app: &Rc<RefCell<App>>, weak: &slint::Weak<AppWindow>) {
    let mut state = app.borrow_mut();
    let App { sessions, screen, chart, tested, list, .. } = &mut *state;
    let running = sessions.latest_test();
    let Some(session) = sessions.latest_mut() else { return };
    let changed = session.poll();
    let over = session.over;
    if let Some(ui) = weak.upgrade() {
        match screen {
            // The page of the running test.
            Screen::Test(test) if Some(*test) == running => {
                // The lines also move between readings.
                chart.update(&ui, &session.run);
                // The clocks show the time at the moment up to which the lines are drawn.
                let tested = tested.at(&session.run, chart.moment(&session.run));
                if changed {
                    view::show(&ui, &session.run, true, &tested);
                } else {
                    view::clocks(&ui, &session.run, &tested);
                }
                ui.global::<Shown>().set_turn(turn(session));
            }
            Screen::List => {
                chart.hear(&session.run);
                if changed {
                    list.own_run_changed(&ui, &session.run);
                }
            }
            Screen::Test(_) | Screen::Saved(_) | Screen::About => chart.hear(&session.run),
        }
        if over {
            let tests = ui.global::<Tests>();
            tests.set_running(false);
            tests.set_stopping(false);
        }
    }
    if over {
        state.changed = Some(Instant::now());
        state.refresh.stop();
        if state.closing {
            let _ = slint::quit_event_loop();
        }
    }
}

/// Connects the chart to the window's events: the plots' size, the wheel, the pointer.
fn wire_chart(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let chart = ui.global::<Chart>();
    let handles = (app.clone(), ui.as_weak());
    chart.on_resized({
        let (app, weak) = handles.clone();
        move |width, height| with_chart(&app, &weak, move |chart, ui, run| chart.resized(ui, run, width, height))
    });
    chart.on_zoom({
        let (app, weak) = handles.clone();
        move |x, delta| {
            // Set by the chart, unless it is busy and handles the wheel later.
            let zoomed = Rc::new(Cell::new(true));
            let says = zoomed.clone();
            with_chart(&app, &weak, move |chart, ui, run| says.set(chart.zoom(ui, run, x, delta)));
            zoomed.get()
        }
    });
    chart.on_pressed({
        let (app, weak) = handles.clone();
        move || with_chart(&app, &weak, |chart, _, _| chart.pressed())
    });
    chart.on_dragged({
        let (app, weak) = handles.clone();
        move |dx| with_chart(&app, &weak, move |chart, ui, run| chart.dragged(ui, run, dx))
    });
    chart.on_reset({
        let (app, weak) = handles.clone();
        move || with_chart(&app, &weak, |chart, ui, run| chart.reset(ui, run))
    });
    chart.on_pointer({
        let (app, weak) = handles.clone();
        move |x, over| with_chart(&app, &weak, move |chart, ui, run| chart.point(ui, run, over.then_some(x)))
    });
    let (app, weak) = handles;
    app.clone().borrow().rescale.start(TimerMode::Repeated, RESCALE, move || with_chart(&app, &weak, |chart, ui, run| chart.rescaled(ui, run)));
}

/// Calls `f` with the chart and the run on the screen.
fn with_chart(app: &Rc<RefCell<App>>, weak: &slint::Weak<AppWindow>, f: impl Fn(&mut chart::State, &AppWindow, Option<&Run>) + 'static) {
    let Some(ui) = weak.upgrade() else { return };
    match app.try_borrow_mut() {
        Ok(mut state) => {
            let (chart, run) = state.shown();
            f(chart, &ui, run);
        }
        // The event came while the run was being shown. It is handled right after.
        Err(_) => {
            let (app, weak) = (app.clone(), weak.clone());
            Timer::single_shot(Duration::ZERO, move || with_chart(&app, &weak, f));
        }
    }
}

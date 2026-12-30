//! For the tests: draws the window into memory the way it is drawn on the screen, and compares the pictures.
//!
//! Slint draws only what has changed since the last picture. If it missed a change, the old text would stay on the
//! screen although the window's values are right, so only the picture shows it.

use crate::{view, AppWindow, ListedRun, Runs, Shown, Tests};
use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType, SoftwareRenderer, TargetPixel};
use slint::platform::{Key, Platform, Renderer, WindowAdapter, WindowEvent, WindowProperties};
use slint::private_unstable_api::re_exports::{AccessibleRole, AccessibleStringProperty, ItemRc, WindowInner};
use slint::{ComponentHandle, LogicalSize, ModelRc, PhysicalSize, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use mogaki::run::Run;

/// The size that the window opens with.
const WIDTH: usize = 900;
const HEIGHT: usize = 840;

/// How long the test on the screen is.
const SECS: u32 = 120;

thread_local! {
    /// The window that Slint gets for the next `AppWindow` of this thread.
    static NEXT: RefCell<Option<Rc<dyn WindowAdapter>>> = const { RefCell::new(None) };
}

/// A pixel of the picture. It is transparent where nothing was drawn, as in Slint's own windows.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Pixel([u8; 4]);

impl TargetPixel for Pixel {
    fn blend(&mut self, color: PremultipliedRgbaColor) {
        let [red, green, blue, alpha] = self.0;
        let mut pixel = PremultipliedRgbaColor { red, green, blue, alpha };
        pixel.blend(color);
        self.0 = [pixel.red, pixel.green, pixel.blue, pixel.alpha];
    }

    fn from_rgb(red: u8, green: u8, blue: u8) -> Self {
        Pixel([red, green, blue, 255])
    }

    fn background() -> Self {
        Pixel([0; 4])
    }
}

struct InMemory;

impl Platform for InMemory {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(NEXT.take().expect("the tests make the windows"))
    }
}

/// A window and its picture on the screen.
pub struct Drawn {
    pub ui: AppWindow,
    window: Rc<MinimalSoftwareWindow>,
    pixels: Vec<Pixel>,
}

impl Drawn {
    /// Drawn as on the screen: only what has changed since the last picture.
    fn in_parts() -> Drawn {
        Self::new(RepaintBufferType::ReusedBuffer)
    }

    /// Each picture drawn whole.
    pub fn whole() -> Drawn {
        Self::new(RepaintBufferType::NewBuffer)
    }

    fn new(kind: RepaintBufferType) -> Drawn {
        // The platform is set for each thread, and each test has its own thread.
        let _ = slint::platform::set_platform(Box::new(InMemory));
        let window = MinimalSoftwareWindow::new(kind);
        NEXT.set(Some(window.clone()));
        let ui = AppWindow::new().unwrap();
        view::prepare(&ui);
        window.set_size(PhysicalSize::new(WIDTH as u32, HEIGHT as u32));
        ui.show().unwrap();
        Drawn { ui, window, pixels: vec![Pixel::background(); WIDTH * HEIGHT] }
    }

    fn draw(&mut self) {
        slint::platform::update_timers_and_animations();
        self.window.draw_if_needed(|renderer| {
            renderer.render(&mut self.pixels, WIDTH);
        });
    }
}

/// The lines of a Core test of `secs` seconds: a reading and a speed four times a second, each with different
/// numbers from the one before.
pub fn a_test(secs: u32) -> Vec<(f64, String)> {
    let mut lines = vec![
        (0.0, r#"{"t": 0.0, "type": "run_start", "test": "core", "loads": ["core"]}"#.to_string()),
        (0.0, r#"{"t": 0.0, "type": "test_start", "loads": ["core"]}"#.to_string()),
        (0.0, r#"{"t": 0.0, "type": "load_ready", "load": "core", "info": ""}"#.to_string()),
    ];
    for i in 1..=secs * 4 {
        let t = i as f64 / 4.0;
        lines.push((t, format!(r#"{{"t": {t}, "type": "sample", "core": {}, "watts": {}, "temp": {}, "core_fps": {}}}"#, 3000 + i * 7 % 200, 280 + i * 3 % 40, 50 + i / 9 % 20, 400 + i * 11 % 90)));
    }
    lines
}

/// The window drawn in parts, as on the screen, has the same picture at every step as the window drawn whole.
#[test]
fn no_text_stays_on_the_screen_as_it_was() {
    let (mut parts, mut whole) = (Drawn::in_parts(), Drawn::whole());
    let (mut run, mut tested) = (Run::default(), view::Tested::default());
    let mut lines = a_test(SECS).into_iter().peekable();
    for step in 0..SECS * 8 {
        let now = step as f64 / 8.0;
        let mut changed = false;
        while let Some((_, line)) = lines.next_if(|(t, _)| *t <= now) {
            run.take_line(&line);
            changed = true;
        }
        let secs = tested.at(&run, now - 0.5);
        for drawn in [&mut parts, &mut whole] {
            // Like `refresh` in main.rs, without the chart.
            if changed {
                view::show(&drawn.ui, &run, true, &secs);
            } else {
                view::clocks(&drawn.ui, &run, &secs);
            }
            drawn.ui.global::<Shown>().set_turn((now / 2.0).fract() as f32);
            drawn.draw();
        }
        let wrong = (0..HEIGHT).find(|y| parts.pixels[y * WIDTH..][..WIDTH] != whole.pixels[y * WIDTH..][..WIDTH]);
        assert_eq!(wrong, None, "after {now} seconds, at {}, this row of the picture is not as it should be", parts.ui.global::<Shown>().get_clock());
    }
}

/// A window that isn't drawn and only remembers the smallest size that it was told to have, as the system's frame
/// around a window does.
struct Frame {
    window: slint::Window,
    renderer: SoftwareRenderer,
    smallest: Cell<Option<LogicalSize>>,
}

impl WindowAdapter for Frame {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn size(&self) -> PhysicalSize {
        PhysicalSize::new(WIDTH as u32, HEIGHT as u32)
    }

    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }

    fn update_window_properties(&self, properties: WindowProperties<'_>) {
        self.smallest.set(properties.layout_constraints().min);
    }
}

/// A screen of 1920 by 1080 pixels has 853 by 480 of the window's at 225 %, and 960 by 540 at 200 %, of which the
/// task bar and the window's title take about 80. The top row needs 831.
#[test]
fn the_window_can_be_small_enough_for_a_small_screen() {
    let _ = slint::platform::set_platform(Box::new(InMemory));
    let frame = Rc::new_cyclic(|frame: &Weak<Frame>| Frame { window: slint::Window::new(frame.clone()), renderer: SoftwareRenderer::new(), smallest: Cell::new(None) });
    NEXT.set(Some(frame.clone()));
    let ui = AppWindow::new().unwrap();
    ui.show().unwrap();
    let smallest = frame.smallest.get().expect("the window has a smallest size");
    assert_eq!((smallest.width, smallest.height), (831.0, 440.0));
}

/// A key that is held down is pressed once, however often the keyboard repeats it.
#[test]
fn a_key_held_down_is_one_press() {
    let drawn = Drawn::whole();
    let window = drawn.ui.window();
    let tab = || {
        window.dispatch_event(WindowEvent::KeyPressed { text: Key::Tab.into() });
        window.dispatch_event(WindowEvent::KeyReleased { text: Key::Tab.into() });
    };
    let held = |text: SharedString| {
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        (0..3).for_each(|_| window.dispatch_event(WindowEvent::KeyPressRepeated { text: text.clone() }));
        window.dispatch_event(WindowEvent::KeyReleased { text });
    };
    let tests = drawn.ui.global::<Tests>();
    let started = Rc::new(Cell::new(0));
    tests.on_start({
        let started = started.clone();
        move || started.set(started.get() + 1)
    });
    tests.set_stop_on_error(true);
    // Without the tests' names there are five stops: the switch, the camera, History, About and Start.
    tab();
    held(" ".into());
    assert!(!tests.get_stop_on_error(), "the switch is off after one press");
    held(" ".into());
    assert!(tests.get_stop_on_error());
    (0..4).for_each(|_| tab());
    held(Key::Return.into());
    assert_eq!(started.get(), 1);
    held(" ".into());
    assert_eq!(started.get(), 2);
}

/// What a screen reader is told of the window: the role and the name of each element, and whether a change of the name
/// is read out.
fn told(ui: &AppWindow) -> Vec<(AccessibleRole, String, bool)> {
    fn add(item: ItemRc, all: &mut Vec<(AccessibleRole, String, bool)>) {
        if item.is_accessible() && item.accessible_role() != AccessibleRole::None {
            let of = |what| item.accessible_string_property(what).unwrap_or_default().to_string();
            all.push((item.accessible_role(), of(AccessibleStringProperty::Label), of(AccessibleStringProperty::LiveRegion) == "polite"));
        }
        let mut child = item.first_child();
        while let Some(item) = child {
            child = item.next_sibling();
            add(item, all);
        }
    }
    let mut all = Vec::new();
    add(ItemRc::new_root(WindowInner::from_pub(ui.window()).component()), &mut all);
    all
}

#[test]
fn a_screen_reader_is_told_each_name_once_and_the_result_when_it_comes() {
    let mut drawn = Drawn::whole();
    let mut run = Run::default();
    let lines = a_test(3).into_iter().map(|(_, line)| line).chain([r#"{"t": 3.5, "type": "run_end", "result": "no_errors", "tested_secs": {"core": 3.0}, "left_out": []}"#.to_string()]);
    lines.for_each(|line| run.take_line(&line));
    let secs = view::Tested::default().at(&run, 3.5);
    view::show(&drawn.ui, &run, true, &secs);
    drawn.ui.global::<crate::Chart>().set_room(true);
    drawn.draw();
    let page = told(&drawn.ui);
    // The result is read out when it takes the place of the status. Nothing else is.
    assert_eq!(page.iter().filter(|(_, _, live)| *live).map(|(_, name, _)| name.as_str()).collect::<Vec<_>>(), ["No Errors Found"]);
    assert_eq!(page.iter().filter(|(role, _, _)| *role == AccessibleRole::Image).map(|(_, name, _)| name.as_str()).filter(|name| *name == "Chart").count(), 1);
    for button in ["History", "About", "Start"] {
        assert_eq!(page.iter().filter(|(_, name, _)| name == button).count(), 1, "{button}");
    }

    // The arrow keys leave the focus on the list, so its name is that of the run that they are on.
    let runs = drawn.ui.global::<Runs>();
    let row = ListedRun { started: "2026-01-31 12:34".into(), test: "Combined".into(), result: "No Errors Found".into(), modified: "Modified test".into(), opens: true, ..Default::default() };
    runs.set_all(ModelRc::new(VecModel::from(vec![row])));
    runs.set_count("1 run in history".into());
    runs.set_by_key(true);
    runs.set_read(true);
    runs.set_shown(true);
    drawn.draw();
    let page = told(&drawn.ui);
    let named = |of: AccessibleRole| page.iter().filter(|(role, _, _)| *role == of).map(|(_, name, _)| name.clone()).collect::<Vec<_>>();
    assert_eq!(named(AccessibleRole::List), ["Combined, started 2026-01-31 12:34: No Errors Found. Modified test"]);
    assert_eq!(named(AccessibleRole::Button).iter().filter(|name| **name == named(AccessibleRole::List)[0]).count(), 1);
    assert_eq!(page.iter().filter(|(_, name, _)| name == "1 run in history").count(), 1);
}

/// The line under each load of a test is as thick as the others, also where a pixel of the window isn't a whole number
/// of the screen's. Where the lines are depends on the texts above them.
#[test]
fn the_lines_under_the_loads_are_equally_thick_at_every_scale() {
    let mut wrong = Vec::new();
    for (scale, thick) in [(1.0, 1), (1.25, 1), (1.5, 2), (1.75, 2), (2.0, 2)] {
        for above in 0..4 {
            let drawn = Drawn::whole();
            let (width, height) = ((WIDTH as f32 * scale) as usize, (HEIGHT as f32 * scale) as usize);
            drawn.ui.window().dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
            drawn.window.set_size(PhysicalSize::new(width as u32, height as u32));
            view::show(&drawn.ui, &Run::of(&mogaki::test::Test::combined()), false, &[0.0; 3]);
            drawn.ui.global::<Shown>().set_notes(vec!["a note"; above].join("\n").into());
            let mut pixels = vec![Pixel::background(); width * height];
            drawn.window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, width);
            });
            // Down a column without text, from under the top row. The first lines there are the loads'.
            let column = |y: usize| pixels[y * width + width * 7 / 10];
            let lined: Vec<usize> = ((80.0 * scale) as usize..height).filter(|&y| column(y) != column(0)).collect();
            let lines: Vec<usize> = lined.chunk_by(|a, b| a + 1 == *b).map(<[usize]>::len).take(3).collect();
            if lines != [thick; 3] {
                wrong.push((scale, above, lines));
            }
        }
    }
    assert!(wrong.is_empty(), "the scale, the lines of text above, and how thick the three lines are: {wrong:?}");
}

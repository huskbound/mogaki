//! The program's environment variables: every `STRESS_…` name there is, in one table.
//!
//! None is needed to test a card. They are for testing the program itself, and for reproducing on one card what
//! another would get: pretend loads, a deliberate fault, another card's sizes, a variant of a load. Most act inside a
//! load, which is a separate process and inherits them.
//!
//! Each is read through this table, which `tests/variables.rs` checks. So a run can name those that were set for it,
//! in the first line of its file and with its result. A `STRESS_…` name that the table doesn't have is reported,
//! since it may be misspelt.

use std::ffi::OsString;
use std::str::FromStr;

/// What every variable's name begins with.
pub const PREFIX: &str = "STRESS_";

/// What a variable affects.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Of {
    /// A run, which then names it.
    Run,
    /// Only the GUI.
    Gui,
    /// Only the program's tests.
    Tests,
}

/// The values a variable takes. Any other is reported when a test starts, and treated as if it weren't set.
/// `STRESS_FAKE` is the exception: set to anything, it makes every load a pretend one, so that a slip in a script
/// doesn't load the card.
#[derive(Clone, Copy, Debug)]
pub enum Takes {
    /// Any value switches it on.
    Anything,
    /// A file or a folder.
    Path,
    /// One of these words.
    OneOf(&'static [&'static str]),
    /// Some of these words, with commas between.
    SomeOf(&'static [&'static str]),
    /// A number from the first to the second.
    From(f64, f64),
    /// A whole number of 32 bits, no less than this.
    Whole(u32),
    /// `640x700`
    Size,
    /// Scripts for the pretend loads (`crate::loads::fake`).
    Scripts,
}

pub struct Variable {
    pub name: &'static str,
    /// A value it takes, for the list.
    pub value: &'static str,
    /// What it does, for the list. In Markdown, as docs/environment-variables.md has it.
    pub does: &'static str,
    pub takes: Takes,
    pub of: Of,
}

impl Variable {
    /// Its value, if it is set to one that it accepts, without the spaces around it: cmd leaves one there in
    /// `set STRESS_INJECT=sys & mogaki sys`.
    pub fn get(&self) -> Option<String> {
        std::env::var(self.name).ok().map(|value| value.trim().to_string()).filter(|value| self.understands(value))
    }

    fn understands(&self, value: &str) -> bool {
        let value = value.trim();
        match self.takes {
            Takes::Anything | Takes::Path => true,
            Takes::OneOf(words) => words.contains(&value),
            Takes::SomeOf(words) => value.split(',').all(|word| words.contains(&word.trim())),
            Takes::From(least, most) => value.parse::<f64>().is_ok_and(|number| (least..=most).contains(&number)),
            Takes::Whole(least) => value.parse::<u32>().is_ok_and(|number| number >= least),
            Takes::Size => size(value).is_some(),
            Takes::Scripts => crate::loads::fake::understands(value),
        }
    }

    /// Its value unchanged, for the name of a file.
    pub fn get_os(&self) -> Option<OsString> {
        std::env::var_os(self.name)
    }

    pub fn is_set(&self) -> bool {
        self.get_os().is_some()
    }

    /// Its value, if it is set to a number.
    pub fn number<T: FromStr>(&self) -> Option<T> {
        self.get()?.parse().ok()
    }

    /// As the list has it: the name with a value.
    pub fn example(&self) -> String {
        format!("{}={}", self.name, self.value)
    }
}

/// "640x700" as two numbers.
pub fn size(text: &str) -> Option<(f32, f32)> {
    let (width, height) = text.split_once('x')?;
    let side = |text: &str| text.trim().parse::<f32>().ok().filter(|side| (1.0..=20_000.0).contains(side));
    Some((side(width)?, side(height)?))
}

const LOADS: &[&str] = &["xbar", "sys", "video", "core"];

pub const FAKE: Variable = Variable {
    name: "STRESS_FAKE",
    value: "\"xbar=error@5;sys=hang@2\"",
    does: "Pretend loads, which touch no GPU and do what a script says, each step at a time in seconds. Steps: `error`, `counted`, `driver`, `crash`, `panic`, `hang`, `stuck`, `faster`, `ready`, `late`, `late-driver`, `noise`, `unavailable`, `shortage`, `unreproducible`, `segment`, `done`. Any value makes every load of the test a pretend one.",
    takes: Takes::Scripts,
    of: Of::Run,
};
pub const INJECT: Variable = Variable {
    name: "STRESS_INJECT",
    value: "xbar",
    does: "The named load (`xbar`, `sys`, `video` or `core`) damages its own data or reference once, on purpose, to show that its check works.",
    takes: Takes::OneOf(LOADS),
    of: Of::Run,
};
pub const HANG_SECS: Variable = Variable { name: "STRESS_HANG_SECS", value: "20", does: "Silence from a running load after which it counts as hung. 20 seconds if unset.", takes: Takes::From(0.1, 86_400.0), of: Of::Run };
pub const CLOCKS: Variable = Variable {
    name: "STRESS_CLOCKS",
    value: "off",
    does: "`off`: the XBAR and SYS clocks aren't measured, as on a PC where they can't be. `fake`: their readings are made up, at about 2,700 and 2,750 MHz. Set for the GUI, it reaches the tests that the GUI starts.",
    takes: Takes::OneOf(&["off", "fake"]),
    of: Of::Run,
};
pub const XBAR_L2_MIB: Variable = Variable {
    name: "STRESS_XBAR_L2_MIB",
    value: "5",
    does: "The XBAR load sizes its buffers for an L2 cache of this many MiB instead of the card's own, to test the sizing for another card.",
    takes: Takes::Whole(1),
    of: Of::Run,
};
pub const XBAR_NUMBERED_TO: Variable = Variable {
    name: "STRESS_XBAR_NUMBERED_TO",
    value: "84",
    does: "The XBAR load takes the card's shader units as numbered up to one less than this, to imitate a card that leaves numbers out. It never takes fewer than the card has.",
    takes: Takes::Whole(0),
    of: Of::Run,
};
pub const SYS_TINY: Variable = Variable { name: "STRESS_SYS_TINY", value: "1", does: "The SYS load with copies of 16 and 4 MiB instead of 256 and 16, for the tests, where the PC does the copying.", takes: Takes::Anything, of: Of::Run };
pub const VIDEO_WITHOUT: Variable = Variable {
    name: "STRESS_VIDEO_WITHOUT",
    value: "av1",
    does: "The Video load leaves these formats out (`hevc`, `av1`, `h264`, with commas between), as on a card whose encoder lacks them.",
    takes: Takes::SomeOf(&["hevc", "av1", "h264"]),
    of: Of::Run,
};
pub const ANY_CARD: Variable = Variable {
    name: "STRESS_ANY_CARD",
    value: "1",
    does: "The Core load accepts a card that isn't NVIDIA's, such as the software driver (`VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json`).",
    takes: Takes::Anything,
    of: Of::Run,
};
pub const CORE_TINY: Variable = Variable { name: "STRESS_CORE_TINY", value: "1", does: "The Core load at a small size, for the software driver.", takes: Takes::Anything, of: Of::Run };
pub const CORE_SEED: Variable = Variable { name: "STRESS_CORE_SEED", value: "1234", does: "The Core load's seed, which is otherwise new every run.", takes: Takes::Whole(0), of: Of::Run };
pub const CORE_NO_RAYS: Variable = Variable { name: "STRESS_CORE_NO_RAYS", value: "1", does: "The Core load leaves ray tracing out, as on a card that can't do it.", takes: Takes::Anything, of: Of::Run };
pub const CORE_NO_JOB: Variable = Variable { name: "STRESS_CORE_NO_JOB", value: "1", does: "The Core load draws its frames without the second job that runs beside each of them.", takes: Takes::Anything, of: Of::Run };
pub const CORE_RAYS_SHARE: Variable = Variable {
    name: "STRESS_CORE_RAYS_SHARE",
    value: "0.9",
    does: "The part of a frame's drawing time that the Core load plans for ray traced paths, from 0.02 to 0.95, instead of 0.36. The rest of the lighting gets what is left.",
    takes: Takes::From(0.02, 0.95),
    of: Of::Run,
};
pub const CORE_STILL_SCENE: Variable = Variable {
    name: "STRESS_CORE_STILL_SCENE",
    value: "1",
    does: "The Core load rebuilds its scene for ray tracing only when the number of objects changes, not for every frame.",
    takes: Takes::Anything,
    of: Of::Run,
};
pub const CORE_PICTURE: Variable = Variable { name: "STRESS_CORE_PICTURE", value: "file.ppm", does: "The Core load saves one heavy frame as a picture before it starts. If it can't, `printed` of the load's `load_end` in the run file says why.", takes: Takes::Path, of: Of::Run };
pub const VK_VALIDATE: Variable = Variable { name: "STRESS_VK_VALIDATE", value: "1", does: "The Core load runs with Vulkan's validation layer. What that reports is in the run file, in `printed` of the load's `load_end`. Where the layer isn't installed the load runs without it, and `info` of its `load_ready` says so.", takes: Takes::Anything, of: Of::Run };
pub const GUI_OPEN: Variable = Variable { name: "STRESS_GUI_OPEN", value: "run.jsonl", does: "The window opens on this saved run, as if it had been opened from the history.", takes: Takes::Path, of: Of::Gui };
pub const GUI_SIZE: Variable = Variable { name: "STRESS_GUI_SIZE", value: "1000x700", does: "The window opens this wide and high, in logical pixels.", takes: Takes::Size, of: Of::Gui };
pub const GUI_CLOSE_AFTER: Variable = Variable { name: "STRESS_GUI_CLOSE_AFTER", value: "5", does: "The window closes itself after this many seconds, as the user would close it.", takes: Takes::From(0.0, 86_400.0), of: Of::Gui };
pub const GUI_LIVE_SPAN: Variable = Variable { name: "STRESS_GUI_LIVE_SPAN", value: "8", does: "The chart of a running test shows this many seconds instead of a minute.", takes: Takes::From(1.0, 86_400.0), of: Of::Gui };
pub const GUI_NO_COPY: Variable = Variable {
    name: "STRESS_GUI_NO_COPY",
    value: "1",
    does: "Copy, in the camera's menu, leaves the clipboard alone and says it is done. `gui/check.py` sets it.",
    takes: Takes::Anything,
    of: Of::Gui,
};
pub const SAVED_RUNS: Variable = Variable {
    name: "STRESS_SAVED_RUNS",
    value: "folder",
    does: "The folder of saved runs that `tests/saved_runs.rs` and two checks of `gui/check.py` read, instead of `win/runs`. The program doesn't read it.",
    takes: Takes::Path,
    of: Of::Tests,
};

/// Every variable, in the order of the list.
pub const ALL: [&Variable; 23] = [
    &FAKE, &INJECT, &HANG_SECS, &CLOCKS, &XBAR_L2_MIB, &XBAR_NUMBERED_TO, &SYS_TINY, &VIDEO_WITHOUT, &ANY_CARD, &CORE_TINY, &CORE_SEED, &CORE_NO_RAYS, &CORE_NO_JOB, &CORE_RAYS_SHARE,
    &CORE_STILL_SCENE, &CORE_PICTURE, &VK_VALIDATE, &GUI_OPEN, &GUI_SIZE, &GUI_CLOSE_AFTER, &GUI_LIVE_SPAN, &GUI_NO_COPY, &SAVED_RUNS,
];

/// The variables of a run that are set, each with its value: what a run's file names in its first line. Of a path only
/// the last part, since a run file is passed on and the folders can have the user's name.
pub fn set_for_a_run() -> Vec<(&'static str, String)> {
    let named = |variable: &Variable, value: OsString| match std::path::Path::new(&value).file_name() {
        Some(name) if matches!(variable.takes, Takes::Path) => name.to_string_lossy().into_owned(),
        _ => value.to_string_lossy().into_owned(),
    };
    ALL.iter().filter(|variable| variable.of == Of::Run).filter_map(|variable| Some((variable.name, named(variable, variable.get_os()?)))).collect()
}

/// The `STRESS_…` names that are set and that the table doesn't have.
pub fn not_known() -> Vec<String> {
    let mut names: Vec<String> = std::env::vars_os().filter_map(|(name, _)| name.into_string().ok()).filter(|name| name.starts_with(PREFIX) && !ALL.iter().any(|variable| variable.name == name)).collect();
    names.sort();
    names
}

/// The variables that are set to a value they don't take, each with that value.
pub fn not_understood() -> Vec<(&'static str, String)> {
    let not_taken = |variable: &&Variable| variable.get_os().map(|value| value.to_string_lossy().into_owned()).filter(|value| !variable.understands(value)).map(|value| (variable.name, value));
    ALL.iter().filter_map(not_taken).collect()
}

/// The list as `mogaki help variables` prints it.
pub fn list() -> String {
    ALL.iter().map(|variable| format!("  {}\n{}", variable.example(), in_lines(&variable.does.replace('`', ""), "      "))).collect::<Vec<_>>().join("\n")
}

/// The words of a text in lines of at most a hundred characters, each of which begins with `indent`.
fn in_lines(text: &str, indent: &str) -> String {
    let mut lines = vec![indent.to_string()];
    for word in text.split_whitespace() {
        let line = lines.last_mut().expect("there is always one");
        if line == indent {
            line.push_str(word);
        } else if line.chars().count() + 1 + word.chars().count() <= 100 {
            line.push_str(&format!(" {word}"));
        } else {
            lines.push(format!("{indent}{word}"));
        }
    }
    lines.join("\n")
}

/// The list as docs/environment-variables.md has it: a table in Markdown.
pub fn table() -> String {
    let rows = ALL.iter().map(|variable| format!("| `{}` | {} |", variable.example(), variable.does));
    ["| Variable | Effect |".to_string(), "|---|---|".to_string()].into_iter().chain(rows).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_variable_has_a_name_of_its_own_and_says_what_it_does() {
        for (i, variable) in ALL.iter().enumerate() {
            assert!(variable.name.starts_with(PREFIX) && variable.name.len() > PREFIX.len(), "{}", variable.name);
            assert!(!variable.value.is_empty() && variable.does.ends_with('.'), "{}", variable.name);
            assert!(variable.understands(variable.value.trim_matches('"')), "{} doesn't take the value that the list has", variable.name);
            assert!(!ALL[..i].iter().any(|other| other.name == variable.name), "{} is in the table twice", variable.name);
        }
    }

    #[test]
    fn what_is_set_is_known_and_what_is_misspelt_is_too() {
        // All in one test, since environment variables are shared by the whole process.
        std::env::set_var(CORE_SEED.name, "1234");
        std::env::set_var(GUI_SIZE.name, "640x700");
        std::env::set_var("STRESS_CORE_SEAD", "1234");
        assert_eq!((CORE_SEED.get().as_deref(), CORE_SEED.number::<u32>(), CORE_SEED.is_set(), CORE_TINY.is_set()), (Some("1234"), Some(1234), true, false));
        assert_eq!(GUI_SIZE.number::<u32>(), None, "640x700 is no number");
        assert!(not_understood().is_empty());
        std::env::set_var(HANG_SECS.name, "soon");
        assert_eq!((not_understood(), HANG_SECS.number::<f64>()), (vec![(HANG_SECS.name, "soon".to_string())], None));
        std::env::remove_var(HANG_SECS.name);
        // A space beside a value, as cmd leaves one in `set STRESS_INJECT=sys & mogaki sys`, isn't part of it.
        for (variable, value) in [(&INJECT, "sys "), (&CLOCKS, " off"), (&HANG_SECS, " 5 ")] {
            std::env::set_var(variable.name, value);
        }
        assert_eq!((INJECT.get().as_deref(), CLOCKS.get().as_deref(), HANG_SECS.number::<f64>()), (Some("sys"), Some("off"), Some(5.0)));
        assert!(not_understood().is_empty() && crate::loads::inject_fault("sys") && !crate::loads::inject_fault("xbar"));
        for variable in [&INJECT, &CLOCKS, &HANG_SECS] {
            std::env::remove_var(variable.name);
        }
        // The GUI's variable changes no run.
        assert!(set_for_a_run().contains(&(CORE_SEED.name, "1234".to_string())));
        assert!(!set_for_a_run().iter().any(|(name, _)| *name == GUI_SIZE.name));
        assert!(not_known().contains(&"STRESS_CORE_SEAD".to_string()));
        assert!(!not_known().iter().any(|name| ALL.iter().any(|variable| variable.name == name)));
        for name in [CORE_SEED.name, GUI_SIZE.name, "STRESS_CORE_SEAD"] {
            std::env::remove_var(name);
        }
    }

    #[test]
    fn a_value_that_a_variable_does_not_take_is_as_if_it_were_not_set() {
        for (variable, taken, not_taken) in [
            (&FAKE, &["1", "", "xbar=", "xbar=error@5;sys=hang@2", "video-ref=stuck@1,done@2.5;core=ready@3"][..], &["XBAR=error@0.3", "error@0.3", "xbar=error@soon", "xbar=eror@1", "xbar=error@-1", "xbar=error@nan"][..]),
            (&INJECT, &["xbar", "core"], &["XBAR", "1", ""]),
            (&HANG_SECS, &["20", "0.5"], &["nan", "inf", "-1", "0", "1s", ""]),
            (&CLOCKS, &["off", "fake"], &["on", ""]),
            (&VIDEO_WITHOUT, &["av1", "av1, hevc"], &["av2", "av1 hevc"]),
            (&CORE_SEED, &["0", "4294967295"], &["-1", "1.5", "4294967296"]),
            (&GUI_SIZE, &["640x700"], &["640", "640x", "0x700", "infx700", "nanx1"]),
            (&GUI_CLOSE_AFTER, &["5", "0"], &["-1", "nan", "1e300"]),
            (&GUI_LIVE_SPAN, &["8"], &["inf", "0"]),
            (&CORE_TINY, &["1", "", "yes"], &[]),
        ] {
            taken.iter().for_each(|value| assert!(variable.understands(value), "{} should take {value:?}", variable.name));
            not_taken.iter().for_each(|value| assert!(!variable.understands(value), "{} shouldn't take {value:?}", variable.name));
        }
    }

    #[test]
    fn the_lists_have_every_variable() {
        let (list, table) = (list(), table());
        for variable in ALL {
            assert!(list.contains(&format!("  {}\n      ", variable.example())), "{}", variable.name);
            assert!(table.contains(&format!("| `{}` | {} |", variable.example(), variable.does)), "{}", variable.name);
        }
        assert!(!list.contains('`'));
        assert_eq!(table.lines().count(), ALL.len() + 2);
    }
}

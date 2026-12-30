//! The loads, and the five tests made of them.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Load {
    Xbar,
    Sys,
    Video,
    Core,
}

impl Load {
    pub const ALL: [Load; 4] = [Load::Xbar, Load::Sys, Load::Video, Load::Core];

    /// The name shown to the user.
    pub fn name(self) -> &'static str {
        match self {
            Load::Xbar => "XBAR",
            Load::Sys => "SYS",
            Load::Video => "Video",
            Load::Core => "Core",
        }
    }

    /// The name used in run files and on the command line.
    pub fn key(self) -> &'static str {
        match self {
            Load::Xbar => "xbar",
            Load::Sys => "sys",
            Load::Video => "video",
            Load::Core => "core",
        }
    }

    pub fn from_key(key: &str) -> Option<Load> {
        Load::ALL.into_iter().find(|load| load.key() == key)
    }

    pub fn speed_unit(self) -> &'static str {
        match self {
            Load::Xbar | Load::Sys => "GB/s",
            Load::Video | Load::Core => "fps",
        }
    }

    /// With how many decimals its speed is written.
    pub fn speed_decimals(self) -> usize {
        match self {
            Load::Sys => 1,
            Load::Xbar | Load::Video | Load::Core => 0,
        }
    }

    /// The speed's name in the samples of a run file.
    pub fn speed_key(self) -> String {
        format!("{}_{}", self.key(), if self.speed_unit() == "fps" { "fps" } else { "gbs" })
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

/// One of the five tests: the loads that run together until the user stops them.
pub struct Test {
    /// The name on the command line and in run files.
    pub name: &'static str,
    /// The name shown in the window.
    pub title: &'static str,
    pub loads: Vec<Load>,
}

use Load::{Core, Sys, Video, Xbar};

impl Test {
    /// The five tests, in the order they are offered.
    pub fn all() -> [Test; 5] {
        [Test::core(), Test::combined(), Test::xbar(), Test::sys(), Test::video()]
    }

    /// The test isn't one of the combined test's loads, so the window shows it apart from those.
    pub fn apart(&self) -> bool {
        let together = Test::combined().loads;
        !self.loads.iter().all(|load| together.contains(load))
    }

    pub fn named(name: &str) -> Option<Test> {
        Test::all().into_iter().find(|test| test.name == name)
    }

    /// All three loads at once. Each can find a fault sooner with the others beside it than alone.
    pub fn combined() -> Test {
        Test { name: "combined", title: "Combined", loads: vec![Xbar, Sys, Video] }
    }

    pub fn xbar() -> Test {
        Test { name: "xbar", title: "XBAR", loads: vec![Xbar] }
    }

    pub fn sys() -> Test {
        Test { name: "sys", title: "SYS", loads: vec![Sys] }
    }

    pub fn video() -> Test {
        Test { name: "video", title: "Video", loads: vec![Video] }
    }

    /// The Core load alone. It isn't part of the combined test because it and the XBAR load both keep the shader
    /// cores busy, and would take turns on the card.
    pub fn core() -> Test {
        Test { name: "core", title: "Core", loads: vec![Core] }
    }
}

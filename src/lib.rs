//! Stress test for the core, XBAR, SYS and video clocks of NVIDIA graphics cards.
//!
//! One program is built on this library, `mogaki`. Without arguments it opens its GUI (`gui/`). With them it runs
//! from the command line (`cli::command`). The engine and each load are copies of the program that it starts with
//! arguments.

pub mod cli;
pub mod clocks;
pub mod crash;
pub mod engine;
pub mod history;
pub mod loads;
mod nv;
pub mod os;
pub mod run;
pub mod variables;
pub mod test;
pub mod text;
pub mod watch;

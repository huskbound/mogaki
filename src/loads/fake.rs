//! A pretend load. It doesn't use the GPU and misbehaves on command, so that every result the engine can give
//! can be tested on any PC: `mogaki load fake --as xbar --script error@5`.
//!
//! The script is a comma-separated list of `what@seconds`. An empty script runs until told to stop.
//!
//! - `error`: reports wrong data.
//! - `counted`: reports wrong data as a load does that goes on after errors.
//! - `driver`: reports a driver error.
//! - `crash`: exits without a message.
//! - `panic`: crashes as a bug in the program would, with the panic's own message.
//! - `hang`: goes silent and ignores requests to stop.
//! - `stuck`: reports that the driver isn't answering, then hangs.
//! - `faster`: reports a speed 30 % higher from then on.
//! - `ready`: reports `ready` only now. Earlier steps of the script happen while the load is still starting.
//! - `late`: reports wrong data after it was asked to stop, as a load's last check can.
//! - `late-driver`: reports a driver error after it was asked to stop.
//! - `noise`: prints bytes that are neither a message nor text.
//! - `unavailable`: reports that it can't run.
//! - `shortage`: reports that the driver is out of memory.
//! - `unreproducible`: reports that the reference recordings didn't agree.
//! - `segment`: announces a new part of the load. If the engine doesn't answer, or answers before the run file has
//!   the message, that is reported as wrong data.
//! - `done`: finishes without being asked to. For a load that counts as a crash. For the recording of the video
//!   references it is the normal end.

use super::{announce, emit, stop_requested, Fatal};
use serde_json::json;
use std::io::Write;
use std::time::{Duration, Instant};

/// The words that a script can have.
const STEPS: [&str; 17] = ["error", "counted", "driver", "crash", "panic", "hang", "stuck", "faster", "ready", "late", "late-driver", "noise", "unavailable", "shortage", "unreproducible", "segment", "done"];

/// Whether this is a value of `STRESS_FAKE`: a script for some of the loads, or a value that only makes them pretend
/// loads.
pub fn understands(scripts: &str) -> bool {
    let step = |step: &str| {
        let (what, at) = step.split_once('@').unwrap_or((step, "0"));
        STEPS.contains(&what) && at.parse::<f64>().is_ok_and(|at| at.is_finite() && at >= 0.0)
    };
    let load = |name: &str| name == "video-ref" || crate::test::Load::from_key(name).is_some();
    matches!(scripts, "" | "1") || scripts.split(';').filter(|part| !part.trim().is_empty()).all(|part| part.split_once('=').is_some_and(|(name, script)| load(name.trim()) && script.trim().split(',').filter(|s| !s.is_empty()).all(step)))
}

pub fn run(args: &[String]) -> Result<(), Fatal> {
    let value_of = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).map(String::as_str).unwrap_or("");
    let mut speed = match value_of("--as") {
        "xbar" => 4000.0,
        "sys" => 150.0,
        "core" => 40.0,
        _ => 170.0,
    };
    let mut script: Vec<(&str, f64)> = value_of("--script").split(',').filter(|step| !step.is_empty())
        .map(|step| step.split_once('@').map_or((step, 0.0), |(what, at)| (what, at.parse().unwrap_or(0.0)))).collect();
    script.sort_by(|a, b| a.1.total_cmp(&b.1));

    // Things that happen before the load is ready.
    match script.first() {
        Some(("unavailable", at)) if *at == 0.0 => return Err(Fatal::could_not_start("the pretend load was told it can't run here")),
        _ => {}
    }
    let say_ready = || emit(json!({"type": "ready", "info": "pretend load"}));
    let mut ready = !script.iter().any(|(what, _)| *what == "ready");
    if ready {
        say_ready();
    }
    let start = Instant::now();
    let mut last_progress = Instant::now();
    let (mut late, mut late_driver) = (false, false);
    let mut script = script.into_iter().peekable();
    while !stop_requested() {
        std::thread::sleep(Duration::from_millis(20));
        if let Some((what, _)) = script.next_if(|(_, at)| start.elapsed().as_secs_f64() >= *at) {
            match what {
                "error" => emit(json!({"type": "error", "count": 3, "what": "3 pretend errors", "details": [{"bits": [100]}]})),
                "counted" => emit(json!({"type": "counted", "what": "a pretend wrong frame", "details": {"lighting": {"squares": 1}}})),
                "faster" => speed *= 1.3,
                "ready" => {
                    ready = true;
                    say_ready();
                }
                "late" => late = true,
                "late-driver" => late_driver = true,
                "noise" => {
                    let mut out = std::io::stdout().lock();
                    let _ = out.write_all(b"\xff\xfe not a message\n").and_then(|()| out.flush());
                }
                "driver" => return Err(Fatal::driver("pretend driver error")),
                "shortage" => return Err(Fatal::driver("pretend CUDA_ERROR_OUT_OF_MEMORY")),
                "unavailable" => return Err(Fatal::could_not_start("the pretend load was told it can't run here")),
                "unreproducible" => return Err(Fatal::unreproducible("two pretend recordings disagreed")),
                "crash" => std::process::exit(101),
                "panic" => panic!("a pretend mistake in the load"),
                "hang" => loop {
                    std::thread::sleep(Duration::from_secs(3600));
                },
                "stuck" => {
                    emit(json!({"type": "stuck", "what": "the pretend driver isn't answering"}));
                    loop {
                        std::thread::sleep(Duration::from_secs(3600));
                    }
                }
                "segment" => {
                    let answered = announce(json!({"type": "segment", "n": 0, "kind": "pretend", "seed": 7, "frame": 0}));
                    // This shows only that the line is in the run file, not that it has reached the disk.
                    let saved = std::fs::read_to_string(value_of("--file")).is_ok_and(|lines| lines.contains("\"segment\""));
                    if !(answered && saved || stop_requested()) {
                        emit(json!({"type": "error", "count": 1, "what": format!("the pretend segment: answered {answered}, in the run file {saved}")}));
                    }
                }
                "done" => return Ok(()),
                _ => return Err(Fatal::could_not_start(format!("unknown step {what} in the pretend load's script"))),
            }
        }
        if ready && last_progress.elapsed().as_secs_f64() >= 0.2 {
            emit(json!({"type": "progress", "speed": speed}));
            last_progress = Instant::now();
        }
    }
    if late || late_driver {
        // About as long as a real load's last check.
        std::thread::sleep(Duration::from_millis(100));
    }
    if late {
        emit(json!({"type": "error", "count": 1, "what": "a pretend error in the last check"}));
    }
    if late_driver { Err(Fatal::driver("pretend driver error in the last check")) } else { Ok(()) }
}

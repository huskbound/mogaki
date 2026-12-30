//! The Core load. It draws frames built like a game's (frame.rs), each one twice so that the two results can be
//! compared, and moves the card through the situations a game puts it in, one kind of segment after another:
//!
//! - `heavy`: the heaviest frames back to back, the next one always waiting, so the card never idles.
//! - `onset`: nothing until the card has lowered its clock, then the heaviest frames at once until the clock is
//!   back up, as at the end of a game's loading screen. Then some short pauses and bursts while the clock is
//!   still up, as when a game stutters.
//! - `top`: the lightest frames that still keep the card at its highest clock.
//! - `low`: the heaviest frames that the card still runs at a lowered clock.
//! - `capped`: frames at a fixed rate whose weight changes from one to the next, as in play under a frame cap.
//!
//! `onset`, `top` and `low` follow the card's core clock, which a thread reads from the driver ten times a second.
//! If the driver doesn't give the clock, they use fixed times and weights instead.
//!
//! An error is a frame whose two drawings differ, a frame that doesn't come back in time, or a card that Vulkan
//! reports as lost.

mod frame;
mod gpu;
mod sizing;
mod steering;

use super::{announce, emit, hash, inject_fault, stop_requested, Fatal};
use crate::variables;
use ash::vk;
use frame::{pass_name, FrameParams, Renderer, Sizes, Trouble, PASSES};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use steering::{Steering, UP};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Heavy,
    Onset,
    Top,
    Low,
    Capped,
}

/// `heavy` gets the most time, as in a game at its highest settings.
const ORDER: [Kind; 7] = [Kind::Heavy, Kind::Onset, Kind::Top, Kind::Heavy, Kind::Onset, Kind::Low, Kind::Capped];
const HEAVY_SECS: f64 = 20.0;
const ONSET_SECS: f64 = 16.0;
const HOLD_SECS: f64 = 12.0;
const CAPPED_SECS: f64 = 10.0;
/// The clock counts as lowered at this part of the highest clock seen in the run.
const LOWERED: f64 = 0.7;
/// The shortest and longest time that an onset waits for the lowered clock, and that it then draws frames. If the
/// clock isn't known it waits and draws for the times in `BLIND_SECS`, which leave the clock time to drop.
const IDLE_SECS: (f64, f64) = (0.3, 4.0);
const BURST_SECS: (f64, f64) = (0.5, 3.0);
const BLIND_SECS: (f64, f64) = (2.0, 1.0);
/// The short pauses and bursts after each onset.
const STEPS: u32 = 6;
/// `top` and `low` draw at this rate, and change the weight of their frames this often.
const HOLD_FPS: f64 = 120.0;
const STEER_EVERY: Duration = Duration::from_millis(300);
const CAPS_FPS: [f64; 5] = [30.0, 45.0, 60.0, 90.0, 120.0];
/// How many frames are queued on the card in the segments that must not let it idle.
const BACK_TO_BACK: usize = 2;
const REPORT_EVERY: Duration = Duration::from_millis(500);

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Heavy => "heavy",
            Kind::Onset => "onset",
            Kind::Top => "top",
            Kind::Low => "low",
            Kind::Capped => "capped",
        }
    }
}

/// The card's core clock in MHz as last read, and the highest seen in this run. 0: not known.
static CLOCK_MHZ: AtomicU32 = AtomicU32::new(0);
static HIGHEST_MHZ: AtomicU32 = AtomicU32::new(0);
/// Whether the driver says that the card's power or temperature limit holds the clock down.
static HELD: AtomicBool = AtomicBool::new(false);

fn watch_clock() {
    std::thread::spawn(|| {
        let Ok(sensors) = crate::nv::nvml::Sensors::open() else { return };
        loop {
            let mhz = sensors.core_mhz().unwrap_or(0);
            CLOCK_MHZ.store(mhz, Ordering::Relaxed);
            HIGHEST_MHZ.fetch_max(mhz, Ordering::Relaxed);
            HELD.store(sensors.held(), Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(100));
        }
    });
}

/// The clock as a part of the highest clock seen. None if the driver doesn't give it.
fn clock() -> Option<f64> {
    let (mhz, highest) = (CLOCK_MHZ.load(Ordering::Relaxed), HIGHEST_MHZ.load(Ordering::Relaxed));
    (mhz > 0 && highest > 0).then(|| mhz as f64 / highest as f64)
}

/// Adds to an error's record when it was seen: seconds into that part of the run, and the card's clock in MHz as
/// last read. A clock that isn't known is left out.
fn seen_at(mut record: Value, into_secs: f64, mhz: u32) -> Value {
    record["into_secs"] = json!(into_secs);
    if mhz > 0 {
        record["mhz"] = json!(mhz);
    }
    record
}

struct Run {
    renderer: Renderer,
    /// The number of the next frame, counted over the whole run.
    frame: u64,
    reported: Instant,
    reported_frames: u64,
    top: Steering,
    low: Steering,
    inject: bool,
    /// The current part of the run, for an error's text, and when it started.
    doing: String,
    doing_since: Instant,
}

pub fn run(args: &[String]) -> Result<(), Fatal> {
    let sizes = if variables::CORE_TINY.is_set() { Sizes::tiny() } else { Sizes::normal() };
    let (width, height) = (sizes.width, sizes.height);
    unsafe {
        let gpu: &'static gpu::Gpu = Box::leak(Box::new(gpu::Gpu::open()?));
        let renderer = Renderer::new(gpu, sizes).map_err(|e| match e {
            vk::Result::ERROR_DEVICE_LOST => Fatal::driver(format!("Vulkan reported {e:?} while the load was being prepared. {}", gpu.describe_loss(&pass_name))),
            // Out of memory, or something that this driver lacks: the load can't run here.
            _ => Fatal::could_not_start(format!("Vulkan couldn't prepare the load on {} ({e:?})", gpu.card_name)),
        })?;
        let mut run = Run { renderer, frame: 0, reported: Instant::now(), reported_frames: 0, top: Steering::top(), low: Steering::low(), inject: inject_fault("core"), doing: "while the load was being prepared".to_string(), doing_since: Instant::now() };
        // The test goes on after errors: report each frame whose drawings differ, and continue.
        run.renderer.keep_going = args.iter().any(|arg| arg == "--keep-going");
        run.renderer.no_job = variables::CORE_NO_JOB.is_set();
        run.renderer.still_scene = variables::CORE_STILL_SCENE.is_set();
        if let Some(share) = variables::CORE_RAYS_SHARE.number::<f64>() {
            run.renderer.set_rays_share(share);
        }
        watch_clock();

        // A new seed for every run, so that runs differ in their data. `STRESS_CORE_SEED` repeats one.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos() ^ d.as_secs() as u32);
        let run_seed = variables::CORE_SEED.number().unwrap_or(hash(now));
        let measured = run.renderer.calibrate(hash(run_seed));
        // Report frames that differed while they were timed, before the first segment starts.
        run.tell_found();
        let measured = match measured {
            Ok(measured) => measured,
            Err(trouble) => return run.fatal(trouble).map_or(Ok(()), Err),
        };
        let r = &run.renderer;
        let scale = (r.scale as f64 * 100.0).round() / 100.0;
        let (shade, job) = (r.shade, [r.job_elements, r.job_rounds]);
        let looks = if shade == 1 { "1 look".to_string() } else { format!("{shade} looks") };
        let rays = r.rays;
        let still = if r.still_scene { " through a still scene" } else { "" };
        let per_pixel = if rays == 0 { format!("{looks} a pixel, no ray tracing") } else { format!("{looks} and {} ray paths a pixel{still}", rays as f64 / 16.0) };
        let pass_times: Vec<String> = PASSES.iter().zip(&measured.passes).map(|(name, ms)| format!("{name} {ms:.1}")).collect();
        let passes = if pass_times.is_empty() { String::new() } else { format!(" ({})", pass_times.join(", ")) };
        let beside = if gpu.own_job_queue { "on a queue of its own" } else { "on the frames' queue" };
        let the_job = if job[0] == 0 { "no job beside the frames".to_string() } else { format!("a job of {} x {} {beside}", job[0], job[1]) };
        // What isn't as usual on this PC, each as a sentence of its own.
        let unusual = [r.smaller_than_usual(), gpu.no_validation_layer.then(|| "Vulkan's validation layer isn't installed".to_string())];
        let unusual: String = unusual.iter().flatten().map(|sentence| format!(". {sentence}")).collect();
        emit(json!({"type": "ready", "info": format!(
            "{width} x {height} on {}, seed {run_seed}, scale {scale}, {per_pixel}, {the_job}. One drawing of a heavy frame takes {:.1} ms{passes}{unusual}",
            gpu.card_name, measured.drawing_ms)}));
        // The frames that are drawn for the picture are checked too, and what goes wrong in them is reported as in a
        // segment.
        if let Some(path) = variables::CORE_PICTURE.get_os() {
            run.doing = "while the picture was being drawn".to_string();
            run.doing_since = Instant::now();
            let saved = run.save_picture(hash(run_seed), std::path::Path::new(&path));
            run.tell_found();
            if let Err(trouble) = saved {
                return run.fatal(trouble).map_or(Ok(()), Err);
            }
        }
        // The speed is counted from here, so the first one that is reported is a mean like those after it.
        (run.reported, run.reported_frames) = (Instant::now(), run.renderer.completed());
        run.renderer.in_the_test = true;

        let mut n = 0u32;
        while !stop_requested() {
            let kind = ORDER[n as usize % ORDER.len()];
            let seed = hash(run_seed ^ hash(n));
            // The engine has this on disk before the segment starts, so it is still there after a crash of the whole
            // PC.
            let mut record = json!({"type": "segment", "n": n, "kind": kind.name(), "seed": seed, "frame": run.frame, "scale": scale, "shade": shade, "rays": rays, "job": job});
            match kind {
                Kind::Top => record["weight"] = json!((run.top.weight as f64 * 1000.0).round() / 1000.0),
                Kind::Low => record["weight"] = json!((run.low.weight as f64 * 1000.0).round() / 1000.0),
                _ => {}
            }
            announce(record);
            run.doing = format!("in {} segment {n} (seed {seed}, scale {scale}, {per_pixel}, job {} x {})", kind.name(), job[0], job[1]);
            run.doing_since = Instant::now();
            let result = run.renderer.reseed(seed).map_err(|e| Trouble::Vulkan(e, run.frame)).and_then(|()| run.segment(kind, seed));
            run.tell_found();
            if let Err(trouble) = result {
                return run.fatal(trouble).map_or(Ok(()), Err);
            }
            n += 1;
        }
    }
    Ok(())
}

impl Run {
    unsafe fn segment(&mut self, kind: Kind, seed: u32) -> Result<(), Trouble> {
        let start = Instant::now();
        let going = |secs: f64| start.elapsed().as_secs_f64() < secs && !stop_requested();
        match kind {
            Kind::Heavy => {
                while going(HEAVY_SECS) {
                    self.draw(seed, 1.0, 1.0, BACK_TO_BACK)?;
                }
            }
            Kind::Onset => {
                let mut round = 0u32;
                while going(ONSET_SECS) {
                    let dice = hash(seed ^ round.wrapping_mul(0x9e3779b9));
                    let part = |shift: u32| (dice >> shift & 255) as f64 / 255.0;
                    // Nothing, until the clock is lowered and for up to half a second more.
                    self.renderer.finish()?;
                    let linger = part(0) * 0.5;
                    self.idle(BLIND_SECS.0, |secs, clock| secs >= IDLE_SECS.1 || (secs >= IDLE_SECS.0 + linger && clock <= LOWERED));
                    // Then frames at once, until the clock is back up and for half a second more. Some onsets use
                    // lighter frames.
                    let weight = [1.0, 1.0, 0.6, 0.3][(dice >> 16 & 3) as usize];
                    let (burst, mut up_since) = (Instant::now(), None);
                    while !stop_requested() {
                        self.draw(seed, weight, 1.0, BACK_TO_BACK)?;
                        let secs = burst.elapsed().as_secs_f64();
                        let enough = match clock() {
                            None => secs >= BLIND_SECS.1,
                            Some(clock) => {
                                if clock >= UP && up_since.is_none() {
                                    up_since = Some(secs);
                                }
                                secs >= BURST_SECS.1 || (secs >= BURST_SECS.0 && up_since.is_some_and(|up| secs >= up + 0.5))
                            }
                        };
                        if enough {
                            break;
                        }
                    }
                    // Short pauses and bursts while the clock is still up, so the load comes and goes at the highest
                    // clock.
                    for step in 0..STEPS {
                        let dice = hash(dice ^ step);
                        self.renderer.finish()?;
                        let pause = 0.03 + (dice & 255) as f64 / 255.0 * 0.27;
                        self.idle(pause, |secs, _| secs >= pause);
                        let burst = Instant::now();
                        let secs = 0.1 + (dice >> 8 & 255) as f64 / 255.0 * 0.3;
                        while burst.elapsed().as_secs_f64() < secs && !stop_requested() {
                            self.draw(seed, 1.0, 1.0, BACK_TO_BACK)?;
                        }
                    }
                    round += 1;
                }
            }
            Kind::Top | Kind::Low => {
                let mut steering = if kind == Kind::Top { self.top } else { self.low };
                let (mut next, mut steered) = (Instant::now(), Instant::now());
                while going(HOLD_SECS) {
                    if steered.elapsed() >= STEER_EVERY {
                        steered = Instant::now();
                        if let Some(clock) = clock() {
                            steering.steer(clock, HELD.load(Ordering::Relaxed));
                        }
                    }
                    // Lighter frames are smaller as well.
                    self.draw(seed, steering.weight, 0.3 + 0.7 * steering.weight, 1)?;
                    wait_for_tick(&mut next, HOLD_FPS);
                }
                *(if kind == Kind::Top { &mut self.top } else { &mut self.low }) = steering;
            }
            Kind::Capped => {
                let fps = CAPS_FPS[hash(seed ^ 1) as usize % CAPS_FPS.len()];
                let mut next = Instant::now();
                while going(CAPPED_SECS) {
                    let weight = 0.15 + 0.85 * (hash(seed ^ self.frame as u32) >> 8) as f32 / 16_777_216.0;
                    self.draw(seed, weight, 1.0, 1)?;
                    wait_for_tick(&mut next, fps);
                }
            }
        }
        self.renderer.finish()
    }

    unsafe fn draw(&mut self, seed: u32, weight: f32, res: f32, in_flight: usize) -> Result<(), Trouble> {
        if self.inject && self.frame == 30 {
            self.renderer.damage_next_frame();
        }
        self.renderer.submit(&FrameParams { seed, frame: self.frame as u32, weight, res }, self.frame, in_flight, false)?;
        self.frame += 1;
        self.tell_found();
        self.report();
        Ok(())
    }

    /// Seconds into this part of the run, and the card's clock as last read, for an error's record.
    fn seen(&self) -> (f64, u32) {
        ((self.doing_since.elapsed().as_secs_f64() * 10.0).round() / 10.0, CLOCK_MHZ.load(Ordering::Relaxed))
    }

    /// If the test goes on after errors: reports the frames whose drawings differed, one message each.
    fn tell_found(&mut self) {
        for (frame, what, details) in std::mem::take(&mut self.renderer.found) {
            let (secs, mhz) = self.seen();
            emit(seen_at(json!({"type": "counted", "what": format!("{what} Frame {frame}, {}.", self.doing), "details": details, "frame": frame}), secs, mhz));
        }
    }

    /// Tells the engine twice a second how many drawings a second were finished. Every frame is two drawings.
    fn report(&mut self) {
        let since = self.reported.elapsed();
        if since >= REPORT_EVERY {
            let done = self.renderer.completed();
            emit(json!({"type": "progress", "speed": (done - self.reported_frames) as f64 / since.as_secs_f64(), "frame": self.frame}));
            self.reported = Instant::now();
            self.reported_frames = done;
        }
    }

    /// Leaves the card idle until `enough(seconds so far, clock)` returns true, or for `blind_secs` if the clock
    /// isn't known.
    fn idle(&mut self, blind_secs: f64, enough: impl Fn(f64, f64) -> bool) {
        let start = Instant::now();
        while !stop_requested() {
            let secs = start.elapsed().as_secs_f64();
            if clock().map_or(secs >= blind_secs, |clock| enough(secs, clock)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            self.report();
        }
    }

    /// Turns what went wrong into the load's last message: Vulkan's error or how long the frame was waited for, where
    /// in the run, and the driver's fault report if there is one. Two drawings that differ are wrong data, which is
    /// reported here, and None is returned. None too for a stop while the load sized itself.
    unsafe fn fatal(&self, trouble: Trouble) -> Option<Fatal> {
        let doing = &self.doing;
        Some(match trouble {
            Trouble::Vulkan(e, frame) => {
                let said = if e == vk::Result::ERROR_DEVICE_LOST { self.renderer.gpu.describe_loss(&pass_name) } else { String::new() };
                Fatal::driver(format!("Vulkan reported {e:?} at frame {frame}, {doing}. {said}").trim_end().to_string())
            }
            Trouble::Stalled { frame, secs, finished: true } => Fatal::driver(format!("Frame {frame} took {secs:.0} seconds, {doing}.")),
            Trouble::Stalled { frame, secs, finished: false } => Fatal::driver(format!("Frame {frame} wasn't finished after {secs:.0} seconds, {doing}.")),
            // What differed is kept: a card that computes wrongly and is then lost has done both.
            Trouble::LostAfterDiffering { frame, what } => {
                let (lost, said) = (vk::Result::ERROR_DEVICE_LOST, self.renderer.gpu.describe_loss(&pass_name));
                Fatal::driver(format!("Vulkan reported {lost:?} at frame {frame}, after its two drawings differed, {doing}. {what} {said}").trim_end().to_string())
            }
            Trouble::SilentAfterDiffering { frame, secs, what } => Fatal::driver(format!("The two drawings of frame {frame} differed, and the card then gave no answer in time ({secs:.0} seconds with the wait for the frame), {doing}. {what}")),
            Trouble::Differs { frame, what, details } => {
                let (secs, mhz) = self.seen();
                emit(seen_at(json!({"type": "error", "count": 1, "what": format!("{what} Frame {frame}, {doing}."), "details": details, "frame": frame}), secs, mhz));
                return None;
            }
            Trouble::Stopped => return None,
        })
    }

    /// Draws some heavy frames and saves the last one as a .ppm picture, to show what the load draws. These frames
    /// are checked like all others. A picture that can't be fetched from the card or can't be saved is reported on
    /// the error output, and the test goes on. Only a card that is lost while the picture is fetched ends it.
    unsafe fn save_picture(&mut self, seed: u32, path: &std::path::Path) -> Result<(), Trouble> {
        const FRAMES: u32 = 8;
        for frame in 0..FRAMES {
            self.renderer.submit(&FrameParams { seed, frame, weight: 1.0, res: 1.0 }, frame as u64, 1, false)?;
            self.renderer.finish()?;
        }
        let (width, height, rgba) = match self.renderer.picture() {
            Ok(picture) => picture,
            Err(e @ vk::Result::ERROR_DEVICE_LOST) => return Err(Trouble::Vulkan(e, FRAMES as u64 - 1)),
            Err(e) => {
                eprintln!("The picture couldn't be fetched from the card ({e:?}).");
                return Ok(());
            }
        };
        let mut file = format!("P6 {width} {height} 255\n").into_bytes();
        file.extend(rgba.chunks(4).flat_map(|pixel| &pixel[..3]));
        if let Err(e) = std::fs::write(path, file) {
            eprintln!("The picture couldn't be saved ({e}).");
        }
        Ok(())
    }
}

/// Sleeps until the next frame is due, at `fps` frames a second. If that time has passed, the next frames are timed
/// from now.
fn wait_for_tick(next: &mut Instant, fps: f64) {
    *next += Duration::from_secs_f64(1.0 / fps);
    let now = Instant::now();
    if *next > now {
        std::thread::sleep(*next - now);
    } else {
        *next = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_that_is_not_known_is_left_out_of_an_errors_record() {
        let record = json!({"type": "counted", "frame": 7});
        assert_eq!(seen_at(record.clone(), 2.6, 757), json!({"type": "counted", "frame": 7, "into_secs": 2.6, "mhz": 757}));
        assert_eq!(seen_at(record, 2.6, 0), json!({"type": "counted", "frame": 7, "into_secs": 2.6}));
    }
}

//! The real Core load, small, on Mesa's software driver for Vulkan, which runs the program's own shaders on the CPU.
//! On a PC without that driver these tests print a note and check nothing.
//!
//! What a card does wrong is played by a go-between for Vulkan (`standin/go_between.rs`), which passes every call on
//! to that driver and holds back what a test asks for.
#![cfg(target_os = "linux")]

mod common;

use common::{go_between, mogaki, new_folder, newest_run};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// From Ubuntu's package mesa-vulkan-drivers.
const SOFTWARE_DRIVER: &str = "/usr/share/vulkan/icd.d/lvp_icd.json";

/// How many of these tests run at a time, and how many threads the driver gets for each of them. The driver does the
/// card's work on the CPU and takes a thread for every core. Side by side on a small PC the loads get so slow that
/// one isn't ready within the engine's 90 seconds, so with fewer than eight cores they run one after the other.
fn share_of_the_pc() -> (usize, usize) {
    let cores = std::thread::available_parallelism().map_or(1, |cores| cores.get());
    let at_a_time = (cores / 4).max(1);
    (at_a_time, cores / at_a_time)
}

/// Waits until this test may start its load. The turn is the test's until its thread ends, which is when the test
/// has ended: the test runner gives every test a thread of its own.
fn wait_for_a_turn() {
    use std::sync::{Condvar, Mutex};
    static RUNNING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());
    struct Turn;
    impl Drop for Turn {
        fn drop(&mut self) {
            *RUNNING.0.lock().unwrap() -= 1;
            RUNNING.1.notify_all();
        }
    }
    thread_local!(static MINE: std::cell::RefCell<Option<Turn>> = const { std::cell::RefCell::new(None) });
    MINE.with(|mine| {
        // A test that starts a second load does that in the turn it has.
        if mine.borrow().is_none() {
            let mut running = RUNNING.0.lock().unwrap();
            while *running >= share_of_the_pc().0 {
                running = RUNNING.1.wait(running).unwrap();
            }
            *running += 1;
            *mine.borrow_mut() = Some(Turn);
        }
    });
}

/// The Core test on that driver, once it is this test's turn. None if the driver isn't installed.
fn core(options: &[&str], runs: &Path) -> Option<Command> {
    if !Path::new(SOFTWARE_DRIVER).exists() {
        eprintln!("NOT CHECKED: {SOFTWARE_DRIVER} isn't there.");
        return None;
    }
    wait_for_a_turn();
    let mut test = mogaki();
    test.arg("core").args(options).arg("--runs").arg(runs).env("VK_ICD_FILENAMES", SOFTWARE_DRIVER).env("STRESS_ANY_CARD", "1").env("STRESS_CORE_TINY", "1").env("STRESS_CLOCKS", "off");
    // Mesa's name for the number of the software driver's threads.
    test.env("LP_NUM_THREADS", share_of_the_pc().1.to_string());
    Some(test)
}

/// The same through the go-between, which gets `wrong` as its list of what goes wrong.
fn core_with(wrong: &str, options: &[&str], runs: &Path) -> Option<Command> {
    let mut test = core(options, runs)?;
    test.env("LD_LIBRARY_PATH", go_between()).env("STANDIN", wrong);
    Some(test)
}

/// Runs a test to its end: its exit code, what it printed, and the lines of its run file.
fn ran(test: &mut Command, runs: &Path) -> (Option<i32>, String, Vec<Value>) {
    let out = test.output().unwrap();
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned(), newest_run(runs))
}

/// The first line of this type in a run file.
fn line_of<'a>(lines: &'a [Value], kind: &str) -> &'a Value {
    lines.iter().find(|line| line["type"] == kind).unwrap_or_else(|| panic!("no {kind} in {lines:?}"))
}

/// The test's first reading, if it has a speed of 0 that isn't the test's. The load tells its first speed when half
/// a second of the test is over, and a frame that the card doesn't answer shows as 0 after half a second at the
/// soonest. The first reading comes a quarter of a second after the first segment's line, or sooner: a 0 in it is
/// left from before the test.
fn speed_0_at_the_start(lines: &[Value]) -> Option<&Value> {
    let segment = lines.iter().position(|line| line["type"] == "segment").unwrap();
    let soon = lines[segment]["t"].as_f64().unwrap() + 0.4;
    lines[segment..].iter().find(|line| line["type"] == "sample").filter(|first| first["core_fps"] == 0.0 && first["t"].as_f64().is_some_and(|t| t < soon))
}

/// What an error's record says differed, in the order the load checks it.
fn kinds(record: &Value) -> Vec<&str> {
    record["details"].as_object().expect("details").keys().map(String::as_str).collect()
}

#[test]
fn a_frame_that_is_drawn_the_same_twice_is_no_error() {
    let runs = new_folder("core_right");
    let Some(mut test) = core(&["--for", "3"], &runs) else { return };
    let out = test.output().unwrap();
    let (said, lines) = (String::from_utf8_lossy(&out.stdout), newest_run(&runs));
    assert!(out.status.code() == Some(0) && said.contains("No Errors Found"), "{said}\n{lines:?}");
    let ready = lines.iter().find(|line| line["type"] == "load_ready").expect("the load was ready");
    assert!(ready["info"].as_str().is_some_and(|info| info.contains("llvmpipe")), "{ready}");
    assert!(lines.iter().any(|line| line["type"] == "sample" && line["core_fps"].as_f64().is_some_and(|fps| fps > 0.0)), "{lines:?}");
    // The first speed is one that was measured in the test.
    assert_eq!(speed_0_at_the_start(&lines), None);
}

#[test]
fn a_frame_that_is_damaged_is_wrong_data() {
    // Frame 30 is the damaged one. How soon it is drawn depends on the speed of the PC.
    let runs = new_folder("core_damaged");
    let Some(mut test) = core(&["--for", "60"], &runs) else { return };
    let out = test.env("STRESS_INJECT", "core").output().unwrap();
    let (said, lines) = (String::from_utf8_lossy(&out.stdout), newest_run(&runs));
    assert!(out.status.code() == Some(1) && said.contains("Error in Core after 0:") && said.contains(": wrong data."), "{said}\n{lines:?}");
    let error = line_of(&lines, "error");
    assert_eq!(error["frame"], 30);
    // The damage is to the sun's direction, which the lighting pass is the first to use. So the lit picture differs,
    // and with it what is made from it, but not the geometry before it or the job beside it.
    let differs = kinds(error);
    assert!(differs.contains(&"lighting") && differs.contains(&"smoke") && (differs.contains(&"history") || differs.contains(&"final image")), "{error}");
    assert!(!["geometry", "surfaces", "job", "adding up"].iter().any(|kind| differs.contains(kind)), "{error}");
}

#[test]
fn a_damaged_frame_is_counted_where_the_test_is_to_go_on() {
    let runs = new_folder("core_counted");
    let Some(mut test) = core(&["--keep-going", "--lines"], &runs) else { return };
    let mut test = test.env("STRESS_INJECT", "core").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let (input, mut lines) = (test.stdin.take(), BufReader::new(test.stdout.take().unwrap()).lines());
    let started = Instant::now();
    let found = lines.by_ref().map_while(Result::ok).take_while(|_| started.elapsed().as_secs() < 60).any(|line| line.contains("\"counted\""));
    // The load keeps drawing for another second. Then the test is stopped by closing its input, as the window does.
    std::thread::sleep(Duration::from_secs(1));
    drop(input);
    lines.for_each(drop);
    assert!(test.wait().unwrap().code() == Some(3) && found);
    let end = newest_run(&runs).pop().unwrap();
    assert_eq!((&end["result"], &end["counted"]), (&json!("errors_counted"), &json!({"core": 1})), "{end}");
}

#[test]
fn a_test_that_is_stopped_while_the_load_gets_ready_ends_at_once() {
    // The test is stopped a second after the load was started, by closing its input as the window does. The load
    // takes far longer than that to size itself.
    let runs = new_folder("core_stopped_early");
    let Some(mut test) = core(&["--lines"], &runs) else { return };
    let mut test = test.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let (input, mut printed) = (test.stdin.take(), BufReader::new(test.stdout.take().unwrap()).lines());
    let started = printed.by_ref().map_while(Result::ok).any(|line| line.contains("\"load_start\""));
    std::thread::sleep(Duration::from_secs(1));
    drop(input);
    printed.for_each(drop);
    let (code, lines) = (test.wait().unwrap().code(), newest_run(&runs));
    // The load ended by itself, without sizing itself to the end: it was never ready, and it wasn't ended by force.
    assert!(started && code == Some(2) && lines.last().unwrap()["result"] == "nothing_ran", "{code:?}\n{lines:?}");
    assert!(!lines.iter().any(|line| line["type"] == "load_ready" || line["type"] == "load_killed"), "{lines:?}");
    assert_eq!(line_of(&lines, "load_end")["exit"], "exit status: 0", "{lines:?}");
}

#[test]
fn work_that_is_not_done_is_counted_by_what_differs_and_a_lost_cards_frame_is_not() {
    // The first run of frame 6's job isn't done, and then the second drawing of frame 9. At frame 12 the card is lost,
    // and the driver calls that frame done. Each time the load asks whether the card is still there. The second time
    // the driver has no memory for an answer, which doesn't make the card a lost one: frame 9 is counted too.
    let runs = new_folder("core_not_done");
    let Some(mut test) = core_with("no-job@6,undrawn@9,short-answer=1,lost-unsaid@12", &["--for", "60", "--keep-going"], &runs) else { return };
    let (code, said, lines) = ran(&mut test, &runs);
    assert!(code == Some(1) && said.contains(": the driver reported an error."), "{said}\n{lines:?}");
    let counted: Vec<&Value> = lines.iter().filter(|line| line["type"] == "counted").collect();
    assert!(counted.len() == 2, "{counted:?}");
    let (job, drawing) = (counted[0], counted[1]);
    assert!(job["frame"] == 6 && kinds(job) == ["job"] && job["details"]["job"].as_u64().is_some_and(|sums| sums > 0), "{job}");
    assert!(job["what"].as_str().unwrap().starts_with("The job beside the frame, run twice, gave two results: "), "{job}");
    // A drawing that wasn't done leaves the sums of an earlier frame. Those differ in every kind of output, except
    // for the glow where the picture has none.
    let differs: Vec<&str> = kinds(drawing).into_iter().filter(|kind| *kind != "glow").collect();
    assert!(drawing["frame"] == 9 && differs == ["geometry", "surfaces", "lighting", "smoke", "history", "final image"], "{drawing}");
    // What came back of the lost card's frame differs too. It isn't counted: the test ends with the driver's error.
    let (error, end) = (line_of(&lines, "test_error"), lines.last().unwrap());
    assert!(error["detail"].as_str().unwrap().starts_with("Vulkan reported ERROR_DEVICE_LOST at frame 12, after its two drawings differed,"), "{error}");
    assert!(end["result"] == "error" && end["kind"] == "driver_error" && end["counted"] == json!({"core": 2}), "{end}");
}

#[test]
fn a_frame_that_never_comes_back_is_an_error_when_the_test_is_stopped() {
    // The test's three seconds are over long before the load gives up on frame 5.
    let runs = new_folder("core_stuck");
    let Some(mut test) = core_with("stuck@5", &["--for", "3"], &runs) else { return };
    let (code, said, lines) = ran(&mut test, &runs);
    assert!(code == Some(1) && said.contains("Error in Core after 0:") && said.contains(": the driver reported an error."), "{said}\n{lines:?}");
    let error = line_of(&lines, "test_error");
    assert!(error["kind"] == "driver_error" && error["detail"].as_str().unwrap().starts_with("Frame 5 wasn't finished after 10 seconds, in heavy segment 0"), "{error}");
}

#[test]
fn a_frame_that_comes_back_late_is_an_error() {
    // Frame 5 of the test takes 11 seconds. Before the test, the first frame that the load draws to size itself takes
    // a second.
    let runs = new_folder("core_late");
    let Some(mut test) = core_with("slow-start=1,late=11@5", &["--for", "60"], &runs) else { return };
    let (code, said, lines) = ran(&mut test, &runs);
    assert!(code == Some(1) && said.contains(": the driver reported an error."), "{said}\n{lines:?}");
    let error = line_of(&lines, "test_error");
    assert!(error["kind"] == "driver_error" && error["detail"].as_str().unwrap().starts_with("Frame 5 took 1"), "{error}");
    // The load said that it was alive while it waited: with a speed of 0 in the test, and with none while it sized
    // itself, so the test doesn't begin with a 0.
    assert!(lines.iter().any(|line| line["type"] == "sample" && line["core_fps"] == 0.0), "{lines:?}");
    assert_eq!(speed_0_at_the_start(&lines), None);
}

#[test]
fn a_wrong_frame_at_a_stop_is_told_in_time_though_the_card_gives_no_answer() {
    // Frame 2 comes back after 8 seconds, long after the test's 3 seconds are over, and its second drawing wasn't
    // done. The load then asks whether the card is still there and gets no answer. A load that is stopped has 12
    // seconds to say what it found, so the question gets what the frame has left of the 10 seconds.
    let runs = new_folder("core_late_then_silent");
    let Some(mut test) = core_with("undrawn@2,late=8@2,no-answer=0", &["--for", "3"], &runs) else { return };
    let (code, said, lines) = ran(&mut test, &runs);
    assert!(code == Some(1) && said.contains(": the driver reported an error."), "{said}\n{lines:?}");
    let detail = line_of(&lines, "test_error")["detail"].as_str().unwrap();
    assert!(detail.starts_with("The two drawings of frame 2 differed, and the card then gave no answer in time (1") && detail.contains(" seconds with the wait for the frame), in heavy segment 0"), "{detail}");
    assert!(detail.contains("). The same frame drawn twice gave two results. They differ in: geometry ("), "{detail}");
}

#[test]
fn a_card_that_is_lost_during_a_frame_is_a_driver_error() {
    // Vulkan may say of the frame that was on a lost card that it is lost, or that it is done. What comes back of a
    // frame that is called done has no meaning: the two drawings differ, and that is no wrong data.
    for (says, wrong) in [("lost", "lost@12"), ("done", "lost-unsaid@12")] {
        let runs = new_folder(&format!("core_lost_{says}"));
        let Some(mut test) = core_with(wrong, &["--for", "60"], &runs) else { return };
        let (code, said, lines) = ran(&mut test, &runs);
        assert!(code == Some(1) && said.contains(": the driver reported an error."), "{says}: {said}\n{lines:?}");
        assert!(!lines.iter().any(|line| line["type"] == "error" || line["type"] == "counted"), "{says}: {lines:?}");
        let (error, detail) = (line_of(&lines, "test_error"), line_of(&lines, "test_error")["detail"].as_str().unwrap());
        let told = if says == "lost" { "Vulkan reported ERROR_DEVICE_LOST at frame 12, in heavy segment 0" } else { "Vulkan reported ERROR_DEVICE_LOST at frame 12, after its two drawings differed, in heavy segment 0" };
        assert!(error["kind"] == "driver_error" && detail.starts_with(told), "{says}: {error}");
        // What differed isn't called wrong data, but it is kept, with the passes and how many squares of each.
        assert!(says == "lost" || detail.contains("). The same frame drawn twice gave two results. They differ in: geometry ("), "{says}: {error}");
    }
}

#[test]
fn a_wrong_frame_among_those_drawn_for_the_picture_is_wrong_data() {
    // The fourth of the frames that are drawn for the picture.
    let (runs, files) = (new_folder("core_picture_wrong"), new_folder("core_picture_wrong_files"));
    let Some(mut test) = core_with("undrawn@3", &["--for", "60"], &runs) else { return };
    let (code, said, lines) = ran(test.env("STRESS_CORE_PICTURE", files.join("picture.ppm")), &runs);
    assert!(code == Some(1) && said.contains("Error in Core after 0:") && said.contains(": wrong data."), "{said}\n{lines:?}");
    let error = line_of(&lines, "error");
    assert!(error["frame"] == 3 && error["what"].as_str().unwrap().ends_with("Frame 3, while the picture was being drawn."), "{error}");
}

#[test]
fn the_picture_shows_a_scene_and_an_error_at_a_segments_start_names_its_frame() {
    // The card is lost when the first segment's hash grid is filled, after the picture and before the test's first
    // frame.
    let (runs, picture) = (new_folder("core_picture"), new_folder("core_picture_files").join("picture.ppm"));
    let Some(mut test) = core_with("lost-work=1", &["--for", "60"], &runs) else { return };
    let (code, said, lines) = ran(test.env("STRESS_CORE_PICTURE", &picture), &runs);
    assert!(code == Some(1) && said.contains(": the driver reported an error."), "{said}\n{lines:?}");
    let error = line_of(&lines, "test_error");
    assert!(error["detail"].as_str().unwrap().starts_with("Vulkan reported ERROR_DEVICE_LOST at frame 0, in heavy segment 0"), "{error}");
    // A frame with all its passes has thousands of colours.
    let file = std::fs::read(&picture).expect("a picture");
    let start = b"P6 320 180 255\n";
    assert!(file.starts_with(start) && file.len() == start.len() + 320 * 180 * 3, "{} bytes", file.len());
    let colours: std::collections::HashSet<&[u8]> = file[start.len()..].chunks(3).collect();
    assert!(colours.len() > 1000, "{} colours", colours.len());
}

#[test]
fn a_card_that_takes_few_work_groups_gets_a_job_that_fits_them() {
    // This card takes 16 work groups in a dispatch's first direction, which hold 1,024 elements of the job. Without
    // that limit the small load's job has up to 4,096, and more than 2,048 where one round isn't enough.
    let runs = new_folder("core_few_groups");
    let Some(mut test) = core_with("groups=16", &["--for", "1"], &runs) else { return };
    let (code, said, lines) = ran(&mut test, &runs);
    assert!(code == Some(0) && said.contains("No Errors Found"), "{said}\n{lines:?}");
    let job = &line_of(&lines, "segment")["job"];
    assert!(job[0].as_u64().is_some_and(|elements| (64..=1024).contains(&elements)), "{job}");
}

#[test]
fn a_picture_that_cannot_be_fetched_is_said_and_the_test_runs() {
    // The driver has no memory for the copy of the picture. The card is still there.
    let (runs, picture) = (new_folder("core_no_picture"), new_folder("core_no_picture_files").join("picture.ppm"));
    let Some(mut test) = core_with("short-work=0", &["--for", "1"], &runs) else { return };
    let (code, said, lines) = ran(test.env("STRESS_CORE_PICTURE", &picture), &runs);
    assert!(code == Some(0) && said.contains("No Errors Found"), "{said}\n{lines:?}");
    let printed = line_of(&lines, "load_end")["printed"].to_string();
    assert!(printed.contains("The picture couldn't be fetched from the card (ERROR_OUT_OF_DEVICE_MEMORY).") && !picture.exists(), "{printed}");
}

#[test]
fn what_a_variable_asks_for_and_cannot_be_had_is_said_and_the_test_runs() {
    // The validation layer isn't in the folder that Vulkan is told to look in, and the picture's folder isn't there.
    let (runs, files) = (new_folder("core_cannot_be_had"), new_folder("core_cannot_be_had_files"));
    let Some(mut test) = core(&["--for", "1"], &runs) else { return };
    test.env("STRESS_VK_VALIDATE", "1").env("VK_LAYER_PATH", &files).env("STRESS_CORE_PICTURE", files.join("no folder").join("picture.ppm"));
    let (code, said, lines) = ran(&mut test, &runs);
    assert!(code == Some(0) && said.contains("No Errors Found"), "{said}\n{lines:?}");
    let ready = line_of(&lines, "load_ready")["info"].as_str().unwrap();
    assert!(ready.contains("llvmpipe") && ready.ends_with("Vulkan's validation layer isn't installed"), "{ready}");
    let printed = line_of(&lines, "load_end")["printed"].to_string();
    assert!(printed.contains("The picture couldn't be saved") && !printed.contains("no folder"), "{printed}");
}

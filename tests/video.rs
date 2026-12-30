//! The real Video load on a stand-in for NVIDIA's libraries (`standin/driver.rs`, which explains the words used in
//! `STANDIN`): what the encoder and decoder get wrong or don't answer, and what the test reports. These tests also
//! run in the release build (`cargo test --release`), which is the one that users have.
#![cfg(target_os = "linux")]

mod common;

use common::{mogaki, new_folder, standin};
use serde_json::Value;
use std::io::Read;
use std::process::Stdio;
use std::time::Instant;

struct Run {
    code: i32,
    said: String,
    lines: Vec<Value>,
    secs: f64,
}

/// Runs the Video test with `goes_wrong` as `STANDIN`.
fn video(name: &str, options: &[&str], goes_wrong: &str, variables: &[(&str, &str)]) -> Run {
    ran("video", name, options, goes_wrong, variables)
}

/// Runs this test with `goes_wrong` as `STANDIN`.
fn ran(test: &str, name: &str, options: &[&str], goes_wrong: &str, variables: &[(&str, &str)]) -> Run {
    let (runs, start) = (new_folder(&format!("video_{name}")), Instant::now());
    let out = mogaki().arg(test).args(options).arg("--runs").arg(&runs)
        .env("LD_LIBRARY_PATH", standin()).env("STANDIN", goes_wrong).env("STRESS_CLOCKS", "off").envs(variables.iter().copied()).output().unwrap();
    let secs = start.elapsed().as_secs_f64();
    let file = std::fs::read_dir(&runs).unwrap().next().expect("a run file").unwrap().path();
    let lines = std::fs::read_to_string(file).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    Run { code: out.status.code().unwrap_or(-1), said: format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)), lines, secs }
}

impl Run {
    #[track_caller]
    fn ended(self, code: i32, saying: &str) -> Run {
        assert!(self.code == code && self.said.contains(saying), "expected {code} and {saying:?}, got {} after {:.1} s:\n{}", self.code, self.secs, self.said);
        self
    }
    /// The lines of this type.
    fn of(&self, kind: &str) -> Vec<&Value> {
        self.lines.iter().filter(|line| line["type"] == kind).collect()
    }
    /// The message of the driver error that ended the test.
    fn driver_said(&self) -> &str {
        self.of("load_fatal")[0]["msg"].as_str().unwrap()
    }
}

const WRONG: &str = "wrong data.";
const DRIVER: &str = "the driver reported an error.";

#[test]
fn right_output_is_no_error() {
    // An encoder that is busy for a moment is tried again.
    let run = video("right", &["--for", "3"], "busy@0,run:busy@1,run:busy@1.1", &[]).ended(0, "No Errors Found");
    assert!(run.of("error").is_empty() && run.of("load_ready")[1]["info"].as_str().unwrap().starts_with("hevc, av1, h264"), "{:?}", run.lines);
}

/// The parts of the test follow each other: eight seconds of each format.
#[test]
fn every_format_gets_its_turn_and_what_is_wrong_is_named_by_its_format() {
    let wrong = "run:wrong-frame@2,run:wrong-picture@4,run:wrong-frame@10.5,run:wrong-picture@13,run:wrong-frame@20,run:wrong-picture@22";
    let run = video("formats", &["--keep-going", "--for", "24"], wrong, &[]).ended(3, "wrong data 6 times");
    let found: Vec<(&str, &str)> = run.of("counted").iter().map(|line| (line["details"][0]["format"].as_str().unwrap(), line["details"][0]["part"].as_str().unwrap())).collect();
    assert_eq!(found, [("hevc", "encoder"), ("hevc", "decoder"), ("av1", "encoder"), ("av1", "decoder"), ("h264", "encoder"), ("h264", "decoder")]);
}

#[test]
fn a_reference_damaged_on_purpose_is_reported() {
    let run = video("inject", &["--for", "6"], "", &[("STRESS_INJECT", "video")]).ended(1, WRONG);
    let detail = &run.of("error")[0]["details"][0];
    assert!(detail["part"] == "encoder" && detail["format"] == "hevc" && detail["pass"] == 1 && detail["frame"] == 3, "{detail}");
}

/// The driver can wait for ever when a session starts. The load says so after 15 seconds, and is started again.
#[test]
fn a_session_that_does_not_start_is_noticed_after_15_seconds() {
    let run = video("start_stuck", &["--for", "16"], "run:open-hangs@0", &[]).ended(0, "Video: the driver didn't answer. Starting it again.");
    let at = |kind: &str, nth: usize| run.of(kind)[nth]["t"].as_f64().unwrap();
    // The second `load_ready` is the test's: the first belongs to the recording.
    let waited = at("load_stuck", 0) - at("load_ready", 1);
    assert!(run.of("load_stuck").len() == 1 && (14.9..17.0).contains(&waited) && run.said.contains("No Errors Found"), "{waited:.2} s:\n{}", run.said);
}

/// Sessions start one at a time. A thread whose turn comes after its part of the test has ended starts none.
#[test]
fn no_session_is_started_for_a_part_of_the_test_that_has_ended() {
    let run = video("late_turn", &["--for", "1"], "run:open-ms=2000", &[]).ended(0, "No Errors Found");
    let at = |kind: &str| run.of(kind).iter().find(|line| line["load"] == "video").unwrap()["t"].as_f64().unwrap();
    // One session is being started when the test ends. Each of the other three would take two more seconds.
    let took = at("load_end") - at("load_ready");
    assert!(took < 5.0, "the load ended {took:.2} s after it was ready");
}

#[test]
fn a_wrong_frame_and_a_wrong_picture_are_wrong_data() {
    let run = video("frame", &["--for", "4"], "run:wrong-frame@1", &[]).ended(1, WRONG);
    assert_eq!(run.of("error")[0]["details"][0]["part"], "encoder");
    let run = video("picture", &["--for", "4"], "run:wrong-picture@1", &[]).ended(1, WRONG);
    assert_eq!(run.of("error")[0]["details"][0]["part"], "decoder");
}

/// A pass through the frames takes a second here, so one is in progress when a format's 8 seconds end.
#[test]
fn what_is_wrong_in_the_last_pass_of_a_format_is_wrong_data() {
    std::thread::scope(|scope| {
        scope.spawn(|| video("last_frame", &["--for", "10"], "run:frame-ms=60,run:wrong-frame@8.4", &[]).ended(1, WRONG));
        scope.spawn(|| video("last_picture", &["--for", "10"], "run:frame-ms=60,run:wrong-picture@8.4", &[]).ended(1, WRONG));
    });
}

#[test]
fn what_is_wrong_in_the_last_pass_of_the_test_is_wrong_data() {
    video("stop_frame", &["--for", "2"], "run:frame-ms=60,run:wrong-frame@2.5", &[]).ended(1, WRONG);
    video("stop_picture", &["--for", "2"], "run:frame-ms=60,run:wrong-picture@2.5", &[]).ended(1, WRONG);
}

#[test]
fn an_error_of_the_decoder_is_told_whatever_the_parser_makes_of_it() {
    for parser in ["parser-answers=0", "parser-answers=999"] {
        let run = video("decoder", &["--for", "4"], &format!("run:decode-answers=999@1,run:{parser}"), &[]).ended(1, DRIVER);
        assert!(run.driver_said().contains("the decoder reported error 999 for a picture"), "{}", run.driver_said());
        // Too little memory for a decoder counts as a shortage, which other programs can cause.
        video("no_memory", &["--for", "4"], &format!("run:decoder-answers=2@0,run:{parser}"), &[]).ended(2, "Video isn't running: out of memory.");
    }
}

#[test]
fn a_shortage_in_one_place_does_not_hide_an_error_in_another() {
    // One session is refused while another is encoding, and a frame of the other fails a moment later.
    let run = video("shortage", &["--for", "4"], "run:frame-ms=50,run:open-answers=10@0.05,run:encode-answers=8@0.1", &[]).ended(1, DRIVER);
    assert!(run.driver_said().contains("error 8"), "{}", run.driver_said());
}

#[test]
fn an_error_of_the_driver_does_not_hide_wrong_frames() {
    // The wrong frame and the error come in the same pass.
    let run = video("both", &["--keep-going", "--for", "4"], "run:frame-ms=50,run:wrong-frame@1.0,run:encode-answers=8@1.1", &[]).ended(1, DRIVER);
    assert_eq!(run.of("run_end")[0]["counted"]["video"], 1, "{:?}", run.of("run_end"));
}

#[test]
fn an_error_does_not_wait_for_a_session_that_does_not_start() {
    let run = video("error_and_hang", &["--for", "10"], "run:frame-ms=50,run:open-hangs@0.05,run:encode-answers=8@0.5", &[]).ended(1, DRIVER);
    assert!(run.secs < 9.0 && run.of("load_stuck").is_empty(), "{:.1} s, {:?}", run.secs, run.lines);
}

/// The driver may never return from closing a session or a decoder that has just failed.
#[test]
fn a_failure_is_told_even_if_what_failed_can_not_be_closed() {
    let during_the_test = [("unclosed_open", "run:open-answers=20@0.05", "error 20 (open session)"), ("unclosed_encode", "run:frame-ms=50,run:encode-answers=20@1", "error 20 (collect encoded frame)"),
        ("unclosed_decode", "run:decode-answers=999@1", "the decoder reported error 999 for a picture")];
    std::thread::scope(|scope| {
        for (name, wrong, said) in during_the_test {
            scope.spawn(move || {
                let run = video(name, &["--for", "4"], &format!("{wrong},run:close-hangs"), &[]).ended(1, DRIVER);
                assert!(run.driver_said().contains(said) && run.of("load_stuck").is_empty(), "{name}: {:?}", run.lines);
            });
        }
        // While the references are recorded: in the session that lists the formats, and in one that encodes.
        scope.spawn(|| video("unclosed_first", &["--for", "2"], "ref:open-answers=8,ref:close-hangs", &[]).ended(2, "Video isn't running: it couldn't start."));
        scope.spawn(|| video("unclosed_recording", &["--for", "2"], "ref:encode-answers=20@0.1,ref:close-hangs", &[]).ended(1, "Error in Video before the test began: the driver reported an error."));
    });
}

#[test]
fn a_shortage_is_one_even_if_what_was_refused_can_not_be_closed() {
    for (name, wrong, reason) in [("unclosed_few", "run:sessions=3,run:close-hangs", "it couldn't start"), ("unclosed_none", "ref:sessions=0,ref:close-hangs", "it couldn't start"), ("unclosed_no_memory", "run:decoder-answers=2@0,run:close-hangs", "out of memory")] {
        video(name, &["--for", "3"], wrong, &[]).ended(2, &format!("Video isn't running: {reason}."));
    }
}

/// A driver that doesn't take one of the load's settings refuses it when the first session of a format is set up,
/// before the card has encoded anything in that format.
#[test]
fn what_is_refused_when_a_format_is_first_set_up_is_no_error() {
    let refused = [("refused_session", "ref:open-answers=8@0.01", "hevc: the encoder reported error 8 (open session)"), ("refused_preset", "ref:preset-answers=8", "hevc: the encoder reported error 8 (get preset)"),
        ("refused_settings", "ref:init-answers=12", "hevc: the encoder reported error 12 (initialize)"),
        // The second format's first session, after the first format was recorded.
        ("refused_second", "ref:frame-ms=10,ref:init-answers=8@3.5", "av1: the encoder reported error 8 (initialize)")];
    std::thread::scope(|scope| {
        for (name, wrong, said) in refused {
            scope.spawn(move || {
                let run = video(name, &["--for", "2"], wrong, &[]).ended(2, "Video isn't running: it couldn't start.");
                assert!(run.of("error").is_empty() && run.of("load_left_out")[0]["detail"] == said, "{name}: {:?}", run.lines);
            });
        }
        // The other loads of a Combined test run without it.
        scope.spawn(|| {
            let run = ran("combined", "refused_combined", &["--for", "2"], "ref:init-answers=8", &[("STRESS_SYS_TINY", "1")]).ended(0, "No Errors Found");
            assert!(run.said.contains("Video isn't running: it couldn't start.") && run.of("run_end")[0]["tested_secs"]["xbar"].as_f64() > Some(1.0), "{}", run.said);
        });
    });
}

#[test]
fn the_same_answer_after_frames_were_encoded_is_an_error() {
    // In the second session of a format, while the references are recorded.
    let recording = [("late_session", "open-answers", "open session"), ("late_preset", "preset-answers", "get preset"), ("late_settings", "init-answers", "initialize")];
    std::thread::scope(|scope| {
        for (name, answers, step) in recording {
            scope.spawn(move || {
                let run = video(name, &["--for", "2"], &format!("ref:frame-ms=10,ref:{answers}=8@0.6"), &[]).ended(1, "Error in Video before the test began: the driver reported an error.");
                assert_eq!(run.driver_said(), format!("hevc: the encoder reported error 8 ({step})"));
            });
        }
        // And when a session is started again during the test.
        scope.spawn(|| {
            let run = video("test_settings", &["--for", "4"], "run:init-answers=8@1", &[]).ended(1, DRIVER);
            assert_eq!(run.driver_said(), "hevc: the encoder reported error 8 (initialize)");
        });
    });
}

/// A recording that hung is started again, in the same folder. What the recording before it set up counts too.
#[test]
fn what_is_refused_after_an_earlier_recording_set_the_format_up_is_an_error() {
    let references = new_folder("video_recorded_again");
    // Records the references as the engine has a load do it, and returns how the load ended. The load stops when its
    // input is closed, so that stays open until the load has ended by itself.
    let record = |goes_wrong: &str| {
        let mut load = mogaki().args(["load", "video-ref", "--dir"]).arg(&references).env("LD_LIBRARY_PATH", standin()).env("STANDIN", goes_wrong)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut said = String::new();
        load.stdout.take().unwrap().read_to_string(&mut said).unwrap();
        load.wait().unwrap();
        let end: Value = serde_json::from_str(said.lines().last().expect("a message")).unwrap();
        (end["kind"].as_str().unwrap_or_default().to_string(), end["msg"].as_str().unwrap_or_default().to_string())
    };
    // Nothing was set up yet: the load can't run.
    assert_eq!(record("init-answers=12"), ("unavailable".to_string(), "hevc: the encoder reported error 12 (initialize)".to_string()));
    // A recording that sets HEVC up and fails in its second session.
    assert_eq!(record("frame-ms=10,open-answers=8@0.6"), ("driver_error".to_string(), "hevc: the encoder reported error 8 (open session)".to_string()));
    // The same refusal as at first, in a recording after that one.
    assert_eq!(record("init-answers=12"), ("driver_error".to_string(), "hevc: the encoder reported error 12 (initialize)".to_string()));
}

#[test]
fn no_session_left_is_a_shortage_by_either_of_its_codes() {
    // The code that says so is no shortage of memory. The older one is the driver's "out of memory" and reads that.
    for (name, wrong, reason) in [("few", "run:sessions=3", "it couldn't start"), ("few_by_10", "run:sessions=3,run:beyond-answers=10", "out of memory"), ("none", "ref:sessions=0", "it couldn't start"), ("none_by_10", "ref:sessions=0,ref:beyond-answers=10", "out of memory")] {
        video(name, &["--for", "3"], wrong, &[]).ended(2, &format!("Video isn't running: {reason}."));
    }
}

/// The load's compiled GPU code is loaded before anything is recorded. CUDA's answers 209 and 227 are about the code
/// itself.
#[test]
fn compiled_code_that_the_driver_refuses_is_told_by_the_card() {
    for (answer, name) in [(209, "NO_BINARY_FOR_GPU"), (227, "INSUFFICIENT_LOADER_VERSION")] {
        // The stand-in's card has compute capability 12.0, which the code is compiled for. So it isn't the card.
        let run = video(&format!("code_{answer}"), &["--for", "2"], &format!("module-answers={answer}"), &[]).ended(2, "Video isn't running: the driver is too old.");
        let detail = run.of("load_left_out")[0]["detail"].as_str().unwrap();
        assert!(detail.contains(&format!("compute capability 12.0; cuModuleLoadData: CUDA_ERROR_{name} ({answer})")), "{detail}");
        // A card that the code isn't compiled for.
        video(&format!("code_{answer}_old_card"), &["--for", "2"], &format!("module-answers={answer},capability=75"), &[]).ended(2, "Video isn't running: this card isn't supported.");
    }
    // Another answer says nothing about the code.
    video("code_300", &["--for", "2"], "module-answers=300", &[]).ended(2, "Video isn't running: it couldn't start.");
}

#[test]
fn a_recording_that_differs_from_the_others_is_wrong_data() {
    for (name, wrong) in [("odd_first", "ref:session-wrong=1"), ("odd_third", "ref:session-wrong=3"), ("odd_two", "ref:session-wrong=2,ref:session-wrong=4"), ("odd_pass", "ref:pass-wrong=1"), ("odd_passes", "ref:pass-wrong=2,ref:pass-wrong=5")] {
        let run = video(name, &["--for", "2"], wrong, &[]).ended(1, "Error in Video before the test began: wrong data.");
        assert_eq!(run.of("test_start").len(), 0, "{name}");
    }
    // With --keep-going the test runs, and compares against what most of the recordings agree on. The encoder's first
    // session is one of HEVC. The decoder's first pass happens once in each of the three formats.
    let run = video("odd_counted", &["--keep-going", "--for", "3"], "ref:session-wrong=1,ref:pass-wrong=1", &[]).ended(3, "wrong data 4 times");
    assert_eq!(run.of("counted").len(), 4, "{:?}", run.of("counted"));
}

#[test]
fn recordings_that_do_not_agree_are_nothing_to_compare_against() {
    let of_the_encoder = (1..=6).step_by(2).map(|n| format!("ref:session-wrong={n}")).collect::<Vec<_>>().join(",");
    let of_the_decoder = (1..=6).step_by(2).map(|n| format!("ref:pass-wrong={n}")).collect::<Vec<_>>().join(",");
    for (name, wrong) in [("unlike_frames", of_the_encoder), ("unlike_pictures", of_the_decoder)] {
        let run = video(name, &["--for", "2"], &wrong, &[]).ended(2, "Video isn't running: its output wasn't repeatable.");
        assert!(run.of("error").is_empty() && run.said.contains("Nothing Ran"), "{}", run.said);
    }
}

#[test]
fn an_encoder_that_hangs_has_stopped_responding_while_preparing_too() {
    let hang_after = [("STRESS_HANG_SECS", "2")];
    let run = video("hang_preparing", &[], "ref:encode-hangs@0.1", &hang_after).ended(1, "Error in Video before the test began: it stopped responding.");
    assert!(run.secs < 12.0, "{:.1} s", run.secs);
    // One of the four encoders hangs during the test while the others go on. After the stop it still doesn't end.
    video("hang_at_the_stop", &["--for", "2"], "run:encode-hangs@1", &hang_after).ended(1, "it stopped responding.");
}

#[test]
fn a_stop_does_not_wait_for_a_session_that_does_not_start() {
    let run = video("start_hangs", &["--for", "2"], "run:open-hangs@1", &[]).ended(0, "No Errors Found");
    assert!(run.secs < 9.0, "{:.1} s", run.secs);
}

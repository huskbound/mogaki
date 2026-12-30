//! The real SYS load on a stand-in for Vulkan (`standin/vulkan.rs`, which explains the words used in `STANDIN`), with
//! small copies: what can go wrong with a copy, and what the test reports.
#![cfg(target_os = "linux")]

mod common;

use common::{mogaki, new_folder, newest_run, standin};
use serde_json::{json, Value};

struct Run {
    lines: Vec<Value>,
}

/// Runs the SYS test with `goes_wrong` as `STANDIN`, and expects this exit code and text.
#[track_caller]
fn sys(name: &str, options: &str, goes_wrong: &str, code: i32, saying: &str) -> Run {
    sys_with(name, options, goes_wrong, &[], code, saying)
}

/// The same, with more set in the program's environment.
#[track_caller]
fn sys_with(name: &str, options: &str, goes_wrong: &str, more: &[(&str, &str)], code: i32, saying: &str) -> Run {
    let runs = new_folder(&format!("sys_{name}"));
    let out = mogaki().arg("sys").args(options.split_whitespace()).arg("--runs").arg(&runs)
        .env("LD_LIBRARY_PATH", standin()).env("STANDIN", goes_wrong).env("STRESS_CLOCKS", "off").env("STRESS_SYS_TINY", "1").envs(more.iter().copied()).output().unwrap();
    let (said, run) = (String::from_utf8_lossy(&out.stdout), Run { lines: newest_run(&runs) });
    assert!(out.status.code() == Some(code) && said.contains(saying), "{goes_wrong}: expected {code} and {saying:?}, got {:?}:\n{said}\n{:?}", out.status.code(), run.of("load_end"));
    run
}

impl Run {
    fn of(&self, kind: &str) -> Vec<&Value> {
        self.lines.iter().filter(|line| line["type"] == kind).collect()
    }
    fn what(&self) -> &str {
        self.of("error")[0]["what"].as_str().unwrap()
    }
}

#[test]
fn right_copies_are_no_error() {
    // Long enough for both jobs, the buffers and the texture.
    let run = sys("right", "--for 7", "", 0, "No Errors Found\n  SYS    0:07\n");
    assert_eq!(run.of("load_ready")[0]["info"], "copy-only queue family 0 on Stand-in card");
}

/// When each of the jobs is running, in seconds: the buffers first, and the texture after 5 seconds.
const JOBS: [(&str, f64); 2] = [("linear 16 MiB", 1.0), ("texture 4 MiB", 6.0)];

#[test]
fn a_flipped_bit_is_found() {
    for (job, at) in JOBS {
        let run = sys("flip", "--for 20", &format!("flip@{at}"), 1, "Error in SYS after 0:0");
        // The wrong word is in both buffers by the time of the check, because one is copied to the other.
        assert_eq!(run.what(), format!("2 wrong 32-bit words after on-card copies ({job})"));
        let details = &run.of("error")[0]["details"];
        assert!(details[0]["buffer"] == "A" && details[1]["buffer"] == "B", "{details}");
        for wrong in details.as_array().unwrap() {
            assert_eq!((&wrong["flipped"], &wrong["second_read"]), (&json!("80000000"), &json!("same, so it is stored")), "{wrong}");
        }
    }
}

/// Covers one of the jobs, so that both can be tested at the same time.
fn copies_that_are_not_done((job, at): (&str, f64)) {
    // 64 KiB of one copy are missing, so both buffers have 64 KiB of wrong words.
    let run = sys(&format!("piece_{at}"), "--for 20", &format!("lost-piece@{at}"), 1, ": wrong data.");
    assert_eq!(run.what(), format!("32768 wrong 32-bit words after on-card copies ({job})"));
    for lost in ["lost-copy", "lost-list"] {
        let run = sys(&format!("{lost}_{at}"), "--for 20", &format!("{lost}@{at}"), 1, ": wrong data.");
        assert!(run.what().ends_with(&format!("({job})")), "{}", run.what());
    }
}

#[test]
fn a_copy_between_buffers_that_is_not_done_is_found() {
    copies_that_are_not_done(JOBS[0]);
    sys("none", "--for 3", "no-copies", 1, ": wrong data.");
}

#[test]
fn a_copy_through_the_texture_that_is_not_done_is_found() {
    copies_that_are_not_done(JOBS[1]);
}

const NO_CARD: &str = "Nothing Ran\n  SYS    didn't run: no NVIDIA card was found\n";

#[test]
fn a_list_of_cards_that_stays_incomplete_is_no_card() {
    // Software between the program and the driver can answer "incomplete" every time the list is asked for. The load
    // is left out at once, and doesn't go on asking.
    let started = std::time::Instant::now();
    let run = sys("incomplete", "--for 2", "list-incomplete", 2, NO_CARD);
    assert!(started.elapsed().as_secs() < 30, "it took {:?}", started.elapsed());
    assert_eq!(run.of("load_left_out")[0]["detail"], "Vulkan found no cards (INCOMPLETE, 5 times in a row)");
    // Incomplete a few times and then whole, as when a card is added meanwhile: the load runs.
    sys("incomplete_3", "--for 1", "list-incomplete=3", 0, "No Errors Found\n  SYS    0:01\n");
}

#[test]
fn a_list_without_an_nvidia_card_is_no_card() {
    let lists = [("count-incomplete", "Vulkan found no cards (INCOMPLETE)"), ("cards-answer=3", "Vulkan found no cards (ERROR_INITIALIZATION_FAILED)"),
        ("no-nvidia-card", "Vulkan found no NVIDIA card"), ("another-card,no-nvidia-card", "Vulkan found no NVIDIA card")];
    for (nth, (goes_wrong, detail)) in lists.into_iter().enumerate() {
        let run = sys(&format!("cards_{nth}"), "--for 1", goes_wrong, 2, NO_CARD);
        assert_eq!(run.of("load_left_out")[0]["detail"], detail, "{goes_wrong}");
    }
    // Two cards, another maker's first: the load runs on the NVIDIA card.
    let run = sys("cards_two", "--for 1", "another-card", 0, "No Errors Found\n  SYS    0:01\n");
    assert_eq!(run.of("load_ready")[0]["info"], "copy-only queue family 0 on Stand-in card");
}

#[test]
fn a_lost_card_is_an_error_and_a_card_without_memory_left_is_none() {
    sys("lost", "--for 20", "wait-answers=4@1", 1, "Error in SYS after 0:01: the driver reported an error.");
    sys("memory", "--for 20", "memory-answers=2", 2, "Nothing Ran\n  SYS    didn't run: out of memory\n");
}

/// Runs the SYS test with the stand-in loaded before everything else, so that the load's own requests for memory go
/// through it.
#[track_caller]
fn sys_on_a_pc_without_memory(name: &str, goes_wrong: &str, code: i32, saying: &str) -> Run {
    let first = standin().join("libvulkan.so.1");
    sys_with(name, "--for 20", goes_wrong, &[("LD_PRELOAD", first.to_str().unwrap())], code, saying)
}

#[test]
fn a_pc_without_memory_for_the_load_leaves_it_out() {
    // No memory for the data that the copies are compared with.
    let run = sys_on_a_pc_without_memory("pc_memory", "pc-memory-gone", 2, "Nothing Ran\n  SYS    didn't run: out of memory\n");
    assert_eq!(run.of("load_left_out")[0]["detail"], "the PC has no memory for 16 MiB of data to compare the copies with");
}

#[test]
fn wrong_data_is_reported_by_a_load_that_gets_no_more_memory() {
    // No memory from half a second on, and a bit that flips after a second.
    let run = sys_on_a_pc_without_memory("pc_memory_later", "pc-memory-gone@0.5,flip@1", 1, ": wrong data.");
    assert_eq!(run.what(), "2 wrong 32-bit words after on-card copies (linear 16 MiB)");
    let details = &run.of("error")[0]["details"];
    assert_eq!((&details[0]["buffer"], &details[0]["flipped"], &details[1]["second_read"]), (&json!("A"), &json!("80000000"), &json!("same, so it is stored")), "{details}");
}

#[test]
fn a_bit_that_is_damaged_before_the_upload_is_found() {
    // STRESS_INJECT flips bit 11 of one word of the first job's data. It is in both buffers after the first copy.
    let run = sys_with("inject", "--for 20", "", &[("STRESS_INJECT", "sys")], 1, "Error in SYS after 0:0");
    assert_eq!(run.what(), "2 wrong 32-bit words after on-card copies (linear 16 MiB)");
    for wrong in run.of("error")[0]["details"].as_array().unwrap() {
        assert_eq!((&wrong["flipped"], &wrong["second_read"]), (&json!("00000800"), &json!("same, so it is stored")), "{wrong}");
    }
}

#[test]
fn one_wrong_word_is_counted_once_in_a_test_that_goes_on() {
    // After wrong data the job goes on with fresh data, so the same damage isn't found at every check.
    let run = sys("counted", "--for 4 --keep-going", "flip@1", 3, "Errors in SYS: wrong data once in 0:04.");
    assert_eq!((run.of("counted").len(), &run.of("run_end")[0]["counted"]), (1, &json!({"sys": 1})));
}

#[test]
fn a_stop_while_a_job_is_set_up_still_checks_its_copies() {
    // The test is over as soon as the load is ready, so the stop comes while the first job is set up. A bit flips in
    // one of the copies of that set-up.
    let run = sys("stop_in_set_up", "--for 0", "flip@0", 1, "Error in SYS after 0:00: wrong data.");
    assert_eq!(run.what(), "2 wrong 32-bit words after on-card copies (linear 16 MiB)");
}

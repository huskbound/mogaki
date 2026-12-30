//! The real XBAR load on a stand-in for CUDA (`standin/driver.rs`, which explains the words used in `STANDIN`): what
//! the card gets wrong or doesn't answer, and what the test reports. The kernel for the card (`gpu/xbar.cu`) doesn't
//! run here, so its checks aren't tested. The stand-in has simpler reads, writes and checks of its own, on the PC.
#![cfg(target_os = "linux")]

mod common;

use common::{mogaki, new_folder, newest_run, standin};
use serde_json::{json, Value};

struct Run {
    said: String,
    lines: Vec<Value>,
}

/// Runs the XBAR test with `goes_wrong` as `STANDIN`, and expects this exit code and text.
#[track_caller]
fn xbar(name: &str, options: &str, goes_wrong: &str, variables: &[(&str, &str)], code: i32, saying: &str) -> Run {
    let runs = new_folder(&format!("xbar_{name}"));
    let out = mogaki().arg("xbar").args(options.split_whitespace()).arg("--runs").arg(&runs)
        .env("LD_LIBRARY_PATH", standin()).env("STANDIN", goes_wrong).env("STRESS_CLOCKS", "off").envs(variables.iter().copied()).output().unwrap();
    let run = Run { said: String::from_utf8_lossy(&out.stdout).into_owned(), lines: newest_run(&runs) };
    assert!(out.status.code() == Some(code) && run.said.contains(saying), "expected {code} and {saying:?}, got {:?}:\n{}\n{:?}", out.status.code(), run.said, run.of("load_end"));
    run
}

impl Run {
    fn of(&self, kind: &str) -> Vec<&Value> {
        self.lines.iter().filter(|line| line["type"] == kind).collect()
    }
    /// The first wrong transfer of the first report.
    fn first_wrong(&self) -> &Value {
        &self.of("error")[0]["details"][0]
    }
}

#[test]
fn right_data_is_no_error() {
    let run = xbar("right", "--for 3", "", &[], 0, "No Errors Found\n  XBAR   0:03\n");
    assert_eq!(run.of("load_ready")[0]["info"], "84 shader units, 16 MiB read and 16 MiB written, L2 cache 64 MiB");
    let speed = run.of("sample").last().unwrap()["xbar_gbs"].as_f64().expect("a speed");
    assert!((3_900.0..=4_000.0).contains(&speed), "{speed}");
}

#[test]
fn a_bit_that_is_damaged_on_the_card_is_found() {
    // STRESS_INJECT damages bit 11 of a word at byte 4096 of the data that is read, here as on a real card.
    let run = xbar("inject", "--for 20", "", &[("STRESS_INJECT", "xbar")], 1, "Error in XBAR after 0:0");
    let wrong = run.first_wrong();
    assert_eq!((&wrong["op"], &wrong["block"], &wrong["bits"], &wrong["second_read"]), (&json!("read"), &json!(256), &json!([11]), &json!("wrong")));
}

#[test]
fn one_wrong_transfer_is_an_error() {
    let run = xbar("read", "--for 20", "wrong-read@1", &[], 1, ": wrong data.");
    let wrong = run.first_wrong();
    // The transfer was wrong, not the card's memory: a second read is correct.
    assert_eq!((&run.of("error")[0]["count"], &wrong["sm"], &wrong["op"], &wrong["bits"], &wrong["second_read"]), (&json!(1), &json!(3), &json!("read"), &json!([7]), &json!("correct")));
    let run = xbar("write", "--for 20", "wrong-write@1", &[], 1, ": wrong data.");
    assert_eq!((&run.first_wrong()["sm"], &run.first_wrong()["op"], &run.first_wrong()["bits"]), (&json!(5), &json!("write"), &json!([94])));
    // A write that never arrives: the old data is still there, and about half of its bits are wrong.
    let run = xbar("lost", "--for 20", "lost-write@1", &[], 1, ": wrong data.");
    assert_eq!((&run.of("error")[0]["count"], &run.first_wrong()["sm"], &run.first_wrong()["op"], &run.first_wrong()["second_read"]), (&json!(1), &json!(6), &json!("write"), &json!("wrong")));
    assert!((35..=93).contains(&run.first_wrong()["bits"].as_array().unwrap().len()), "{}", run.first_wrong());
    // With --keep-going it is counted.
    let run = xbar("counted", "--for 3 --keep-going", "wrong-read@1", &[], 3, "Errors in XBAR: wrong data once in 0:03.");
    assert_eq!(run.of("run_end")[0]["counted"], json!({"xbar": 1}));
}

#[test]
fn wrong_data_just_before_the_driver_gives_up_is_said_too() {
    // The second wrong transfer comes within a second of the first, so it is kept for the next report. The driver
    // fails before that, so it is reported when the load ends.
    let run = xbar("both", "--for 20 --keep-going", "wrong-read@1,wrong-read@1.3,launch-answers=700@1.4", &[], 1, ": the driver reported an error.");
    assert_eq!(run.of("counted").len(), 2, "{:?}", run.lines);
    let run = xbar("driver", "--for 20", "launch-answers=700@1", &[], 1, ": the driver reported an error.");
    assert!(run.of("error").is_empty());
}

#[test]
fn a_launch_in_which_two_blocks_hand_back_one_number_is_not_counted() {
    // Two blocks with one shader unit number write to the same places, and one reads back what the other wrote: 32
    // wrong transfers that the card didn't make. The run file says that the launch was left out.
    let run = xbar("same", "--for 3", "same-number@1", &[], 0, "No Errors Found\n  XBAR   0:03\n");
    assert!(run.of("error").is_empty(), "{:?}", run.of("error"));
    let printed = run.of("load_end")[0]["printed"].as_array().expect("lines that the load printed").clone();
    assert!(printed.contains(&json!("launches not counted because two blocks handed back one shader unit number: 1, with 32 wrong transfers")), "{printed:?}");
    // What was seen before such a launch and not yet reported is reported as it was: one wrong read. It comes half a
    // second before that launch, so that a PC that is held up for a moment doesn't put both into one launch.
    let run = xbar("same_later", "--for 3 --keep-going", "wrong-read@1,wrong-read@1.3,same-number@1.8", &[], 3, "Errors in XBAR: wrong data 2 times in 0:03.");
    let later = run.of("counted")[1];
    assert_eq!((&later["count"], later["details"].as_array().unwrap().len(), &later["details"][0]["op"]), (&json!(1), 1, &json!("read")), "{later}");
}

#[test]
fn a_load_that_can_count_less_than_half_of_its_launches_is_left_out() {
    // From the first second on, two blocks hand back one number in every launch. The load checks nothing then, and a
    // pass would say nothing about the card. It gives up at the launch that makes it more than half of a thousand.
    let run = xbar("same_always", "--for 60", "same-numbers@1", &[], 2, "XBAR isn't running: it couldn't check its work.\n");
    assert!(run.said.contains("Nothing Ran\n  XBAR   0:1") && run.said.contains(", then stopped: it couldn't check its work\n"), "{}", run.said);
    assert!(run.of("error").is_empty() && run.of("counted").is_empty(), "{:?}", run.lines);
    let left_out = run.of("load_left_out")[0];
    assert_eq!((left_out["reason"].as_str(), left_out["detail"].as_str()),
        (Some("could_not_check"), Some("more than 500 of 1000 launches in a row weren't counted, because two of their blocks handed back one shader unit number")));
    let printed = run.of("load_end")[0]["printed"].as_array().expect("lines that the load printed").clone();
    assert!(printed.contains(&json!("launches not counted because two blocks handed back one shader unit number: 501, with 16032 wrong transfers")), "{printed:?}");
}

#[test]
fn a_launch_that_is_not_counted_is_noted_even_if_the_driver_fails_right_after() {
    // One wrong read is reported at once, and a second one waits for the next report. Then a launch hands one number
    // back twice, and the driver fails when the load cuts the kernel's log back to the read that waits.
    let run = xbar("same_then_driver", "--for 20 --keep-going", "wrong-read@1,wrong-read@1.3,same-number@1.8,write-answers=700@1", &[], 1, ": the driver reported an error.");
    let failed = run.of("load_fatal")[0]["msg"].as_str().unwrap();
    assert!(failed.contains("cuMemcpyHtoD"), "{failed}");
    let printed = run.of("load_end")[0]["printed"].as_array().expect("lines that the load printed").clone();
    for note in ["two blocks of one launch handed back shader unit number 7, so each may have read back what the other wrote: such a launch isn't counted",
        "launches not counted because two blocks handed back one shader unit number: 1, with 32 wrong transfers"] {
        assert!(printed.contains(&json!(note)), "{note}: {printed:?}");
    }
    // The log still has that launch's 32 entries, after the read that waited. The last report leaves them out.
    assert_eq!(run.of("counted").len(), 2, "{:?}", run.lines);
    let last = run.of("counted")[1];
    assert!(last["count"] == 1 && last["what"].as_str().unwrap().contains("Of the 1 looked at") && last["details"][0]["op"] == "read", "{last}");
}

#[test]
fn a_card_that_leaves_out_numbers_has_room_for_all_of_them() {
    // 84 shader units, the last one numbered 173, with a cache of 5 MiB. A buffer sized for 84 units would have 5,376
    // chunks of 32 blocks, and the last of the 174 x 32 groups would write past its end. The stand-in would then end
    // the load.
    let run = xbar("numbers", "--for 2", "left-out-numbers=90,cache-mib=5", &[], 0, "No Errors Found");
    assert_eq!(run.of("load_ready")[0]["info"], "84 shader units numbered up to 173, 1 MiB read and 2.7 MiB written, L2 cache 5 MiB");
}

#[test]
fn a_card_without_memory_left_is_no_error() {
    xbar("memory", "--for 20", "alloc-answers=2", &[], 2, "Nothing Ran\n  XBAR   didn't run: out of memory\n");
}

#[test]
fn a_driver_that_refuses_the_compiled_code_for_its_card_is_too_old() {
    let left_out = |why: &str| format!("Nothing Ran\n  XBAR   didn't run: {why}\n");
    // CUDA's answers that are about the compiled code itself.
    for (answer, name) in [(200, "INVALID_IMAGE"), (209, "NO_BINARY_FOR_GPU"), (222, "UNSUPPORTED_PTX_VERSION"), (227, "INSUFFICIENT_LOADER_VERSION")] {
        // The stand-in's card has compute capability 12.0, which the code is compiled for. So it isn't the card.
        let run = xbar(&format!("code_{answer}"), "--for 2", &format!("module-answers={answer}"), &[], 2, &left_out("the driver is too old"));
        let detail = run.of("load_left_out")[0]["detail"].as_str().unwrap();
        assert!(detail.contains(&format!("compute capability 12.0; cuModuleLoadData: CUDA_ERROR_{name} ({answer})")), "{detail}");
        // A card that the code isn't compiled for.
        xbar(&format!("code_{answer}_old_card"), "--for 2", &format!("module-answers={answer},capability=75"), &[], 2, &left_out("this card isn't supported"));
    }
    // CUDA's own answer for a driver that is too old, on any card.
    xbar("code_36", "--for 2", "module-answers=36", &[], 2, &left_out("the driver is too old"));
    xbar("code_36_old_card", "--for 2", "module-answers=36,capability=75", &[], 2, &left_out("the driver is too old"));
    // Other answers say nothing about the code.
    xbar("code_300", "--for 2", "module-answers=300", &[], 2, &left_out("it couldn't start"));
    xbar("code_2", "--for 2", "module-answers=2", &[], 2, &left_out("out of memory"));
}

#[test]
fn an_l2_cache_of_unknown_size_is_said() {
    // The driver gives no size. The buffers are as large as on a card with a large cache.
    let run = xbar("no_cache_size", "--for 1", "cache-mib=0", &[], 0, "No Errors Found");
    assert_eq!(run.of("load_ready")[0]["info"], "84 shader units, 16 MiB read and 16 MiB written, L2 cache of unknown size");
}

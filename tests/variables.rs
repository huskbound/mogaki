//! The program's environment variables (`src/variables.rs`): a run names those that were set for it wherever its
//! result is shown, an unknown name is reported, each is read through the table, and the list in
//! docs/environment-variables.md matches the table. The loads are the pretend ones, which a variable sets.

mod common;

use common::mogaki;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use mogaki::variables::{self, ALL};

fn printed(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn first_line(file: &Path) -> Value {
    serde_json::from_str(std::fs::read_to_string(file).unwrap().lines().next().expect("a first line")).expect("JSON")
}

fn newest(folder: &Path) -> PathBuf {
    std::fs::read_dir(folder).unwrap().filter_map(|entry| Some(entry.ok()?.path())).max().expect("a run file")
}

#[test]
fn a_run_names_the_variables_that_were_set_for_it() {
    let runs = common::new_folder("variables_named");
    // The third is for the GUI only, so the run doesn't name it.
    let test = mogaki().args(["xbar", "--for", "1", "--runs"]).arg(&runs).env("STRESS_FAKE", "xbar=").env("STRESS_HANG_SECS", "5").env("STRESS_GUI_SIZE", "640x700").output().unwrap();
    let named = "Modified test: STRESS_FAKE, STRESS_HANG_SECS";
    // Under the result.
    assert!(printed(&test).contains(&format!("\nNo Errors Found\n  XBAR   0:01\n{named}\nSaved to ")), "{}", printed(&test));
    assert!(!printed(&test).contains("isn't a variable"), "{}", printed(&test));

    // In the first line of the file, with their values.
    let file = newest(&runs);
    let set = json!({"STRESS_FAKE": "xbar=", "STRESS_HANG_SECS": "5"});
    assert_eq!(first_line(&file)["variables"], set);

    // And when the run is shown again.
    let shown = mogaki().arg("show").arg(&file).output().unwrap();
    assert_eq!(printed(&shown), format!("No Errors Found\n  XBAR   0:01\n{named}\n"));
    let shown: Value = serde_json::from_str(printed(&mogaki().args(["show", "--lines"]).arg(&file).output().unwrap()).trim_end()).unwrap();
    assert_eq!(shown["variables"], set);
    let listed = printed(&mogaki().args(["runs", "--runs"]).arg(&runs).output().unwrap());
    assert!(listed.lines().nth(1).is_some_and(|row| row.ends_with(&format!("  No Errors Found   {named}"))), "{listed}");

    // With --lines, the first line that is printed has them too.
    let lines = mogaki().args(["xbar", "--lines", "--for", "1", "--runs"]).arg(&runs).env("STRESS_FAKE", "xbar=").env("STRESS_CLOCKS", "fake").output().unwrap();
    let start: Value = printed(&lines).lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()).find(|line| line["type"] == "run_start").expect("the run's first line");
    assert_eq!(start["variables"], json!({"STRESS_FAKE": "xbar=", "STRESS_CLOCKS": "fake"}));
}

#[test]
fn every_variable_of_a_run_marks_it() {
    let runs = common::new_folder("variables_all");
    // Each is set to the value that the table gives for it. The loads are the pretend ones.
    let set = ALL.iter().map(|variable| (variable.name, variable.value));
    let out = mogaki().args(["xbar", "--for", "1", "--runs"]).arg(&runs).envs(set).env("STRESS_FAKE", "xbar=").output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", printed(&out));
    let first = first_line(&newest(&runs));
    for variable in ALL {
        let of_a_run = !variable.name.starts_with("STRESS_GUI_") && variable.name != "STRESS_SAVED_RUNS";
        assert_eq!(first["variables"].get(variable.name).is_some(), of_a_run, "{}: {first}", variable.name);
    }
}

#[test]
fn a_run_that_no_variable_was_set_for_names_none() {
    // Without pretend loads a run would load the card, so its file is written here, with the first line that the
    // engine writes when no variable is set.
    let runs = common::new_folder("variables_none");
    let file = runs.join("run_20261219_100000_combined.jsonl");
    std::fs::write(&file, format!("{}{}", common::START.replacen("\"loads\"", "\"variables\":{},\"loads\"", 1), common::NO_ERRORS)).unwrap();
    assert!(first_line(&file)["variables"].is_object());
    assert_eq!(printed(&mogaki().arg("show").arg(&file).output().unwrap()), "No Errors Found\n  XBAR   1:00\n  SYS    1:00\n");
    let listed = printed(&mogaki().args(["runs", "--runs"]).arg(&runs).output().unwrap());
    assert!(!listed.contains("Modified") && listed.lines().filter(|row| row.ends_with("  No Errors Found")).count() == 1, "{listed}");
}

#[test]
fn a_name_that_is_no_variable_of_the_program_is_said() {
    let runs = common::new_folder("variables_misspelt");
    // The second lacks its last letter. The third is used by the tests only: the program knows it but doesn't read
    // it.
    let test = mogaki().args(["xbar", "--for", "1", "--runs"]).arg(&runs).env("STRESS_FAKE", "xbar=").env("STRESS_HANG_SEC", "5").env("STRESS_SAVED_RUNS", "somewhere").output().unwrap();
    let said = printed(&test);
    assert!(said.contains("\nSTRESS_HANG_SEC isn't a variable of this program.\n") && !said.contains("STRESS_SAVED_RUNS"), "{said}");
    assert!(said.contains("\nModified test: STRESS_FAKE\n"), "{said}");
    let lines: Vec<Value> = std::fs::read_to_string(newest(&runs)).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(lines[0]["variables"], json!({"STRESS_FAKE": "xbar="}));
    let unknown: Vec<&str> = lines.iter().filter(|line| line["type"] == "unknown_variable").filter_map(|line| line["name"].as_str()).collect();
    assert_eq!(unknown, ["STRESS_HANG_SEC"]);
}

#[test]
fn a_value_that_a_variable_does_not_take_is_said() {
    let runs = common::new_folder("variables_values");
    // If the script isn't understood the loads are still pretend ones, so the card is never loaded.
    let test = mogaki().args(["xbar", "--for", "1", "--runs"]).arg(&runs).env("STRESS_FAKE", "xbar=eror@0.1").env("STRESS_HANG_SECS", "1s").output().unwrap();
    let said = printed(&test);
    assert!(said.contains("\nSTRESS_FAKE=xbar=eror@0.1 isn't understood.\nSTRESS_HANG_SECS=1s isn't understood.\n") && said.contains("No Errors Found"), "{said}");
    let lines: Vec<Value> = std::fs::read_to_string(newest(&runs)).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let noted: Vec<(&str, &str)> = lines.iter().filter(|line| line["type"] == "variable_not_understood").filter_map(|line| Some((line["name"].as_str()?, line["value"].as_str()?))).collect();
    assert_eq!(noted, [("STRESS_FAKE", "xbar=eror@0.1"), ("STRESS_HANG_SECS", "1s")]);
    assert!(lines.iter().any(|line| line["type"] == "load_ready" && line["info"] == "pretend load"), "{lines:?}");
}

/// Run files get shared, and a folder's name can be the user's.
#[test]
fn a_run_names_the_file_of_a_variable_without_its_folder() {
    let runs = common::new_folder("variables_path");
    let picture = Path::new("home").join("someone").join("frame.ppm");
    let test = mogaki().args(["xbar", "--for", "0.5", "--lines", "--runs"]).arg(&runs).env("STRESS_FAKE", "xbar=").env("STRESS_CORE_PICTURE", &picture).output().unwrap();
    let file = std::fs::read_to_string(newest(&runs)).unwrap();
    assert_eq!(first_line(&newest(&runs))["variables"], json!({"STRESS_FAKE": "xbar=", "STRESS_CORE_PICTURE": "frame.ppm"}));
    assert!(!file.contains("someone") && !printed(&test).contains("someone"), "{file}");
}

#[test]
fn a_space_beside_a_value_is_not_part_of_it() {
    for (value, measured) in [("fake ", json!(["xbar", "sys"])), (" off", json!([]))] {
        let runs = common::new_folder("variables_spaces");
        let test = mogaki().args(["xbar", "--for", "0.5", "--runs"]).arg(&runs).env("STRESS_FAKE", " xbar= ").env("STRESS_CLOCKS", value).output().unwrap();
        assert!(test.status.code() == Some(0) && !printed(&test).contains("isn't understood"), "{}", printed(&test));
        let file = std::fs::read_to_string(newest(&runs)).unwrap();
        assert_eq!(first_line(&newest(&runs))["clocks"], measured, "{value:?}: {file}");
        // The clocks that aren't measured say that it is the variable's doing.
        assert_eq!(file.matches("\"why\":\"STRESS_CLOCKS=off\"").count(), if value == " off" { 2 } else { 0 }, "{file}");
    }
}

/// Finds every Rust file in this folder and the folders inside it.
fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()) {
        if entry.is_dir() {
            sources(&entry, found);
        } else if entry.extension().is_some_and(|extension| extension == "rs") {
            found.push(entry);
        }
    }
}

#[test]
fn every_variable_is_read_through_the_table() {
    // A variable that is read directly by its name would change a run without being listed as set. So only the table's
    // file may have such a name in a string.
    let app = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    sources(&app.join("src"), &mut files);
    sources(&app.join("gui").join("src"), &mut files);
    assert!(files.len() > 20, "the program's files weren't found: {files:?}");
    let named = format!("\"{}", variables::PREFIX);
    for file in files.iter().filter(|file| !file.ends_with("src/variables.rs")) {
        let text = std::fs::read_to_string(file).unwrap();
        if let Some((n, line)) = text.lines().enumerate().find(|(_, line)| line.contains(&named)) {
            panic!("{}:{}: a variable is named outside the table (src/variables.rs): {}", file.display(), n + 1, line.trim());
        }
    }
}

/// The steps of a pretend load are listed where they are read (`STEPS` in src/loads/fake.rs), in the comment above,
/// and in the variable's text. A step that is missing from the first isn't understood, and one that is missing from the
/// others is known to nobody.
#[test]
fn the_steps_of_a_pretend_load_are_the_same_wherever_they_are_listed() {
    let source = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/loads/fake.rs")).unwrap();
    let every_other = |text: &str, quote: char| text.split(quote).skip(1).step_by(2).map(str::to_string).collect::<Vec<_>>();
    let read = every_other(source.lines().find(|line| line.starts_with("const STEPS")).expect("the list of the steps"), '"');
    assert!(read.len() > 10 && read.contains(&"error".to_string()), "{read:?}");
    assert_eq!(every_other(variables::FAKE.does, '`'), read, "the text of the variable");
    let explained: Vec<String> = source.lines().filter_map(|line| Some(line.strip_prefix("//! - `")?.split_once('`')?.0.to_string())).collect();
    let sorted = |mut steps: Vec<String>| {
        steps.sort();
        steps
    };
    assert_eq!(sorted(explained), sorted(read), "the comment in src/loads/fake.rs");
}

#[test]
fn the_document_and_the_help_list_the_variables_as_the_table_has_them() {
    let document = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/environment-variables.md")).unwrap();
    assert!(document.contains(&variables::table()), "docs/environment-variables.md should have the table as it is in src/variables.rs:\n\n{}\n", variables::table());
    let rows = document.lines().filter(|line| line.starts_with(&format!("| `{}", variables::PREFIX))).count();
    assert_eq!(rows, variables::ALL.len(), "docs/environment-variables.md has a row of a variable that the table doesn't have");

    let help = mogaki().args(["help", "variables"]).output().unwrap();
    assert_eq!(help.status.code(), Some(0));
    // Each with all of its words, in lines that a terminal has room for.
    let in_one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    for variable in variables::ALL {
        assert!(printed(&help).contains(&format!("\n  {}\n      ", variable.example())), "{}: {}", variable.name, printed(&help));
        assert!(in_one_line(&printed(&help)).contains(&in_one_line(&variable.does.replace('`', ""))), "{}: {}", variable.name, printed(&help));
    }
    let longest = printed(&help).lines().map(|line| line.chars().count()).max().unwrap();
    assert!(longest <= 110, "a line of {longest} characters: {}", printed(&help));
    assert!(printed(&mogaki().arg("help").output().unwrap()).contains("mogaki help variables"));
}

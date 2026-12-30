//! If the program itself crashes, it leaves a file with the reason in the folder of the runs, since a program that
//! was started by a double-click has nowhere to print. If that folder can't be written to, the file goes to the
//! folder for temporary files, with the program's name at the start of its own. What a load prints about its crash is
//! in the `load_end` line of the run file.

use crate::os::local_time;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

/// One start of the program leaves at most this many files.
const MOST_NOTES: u32 = 3;

/// Makes every panic in this process leave a file. It is printed as well.
pub fn note_panics() {
    let as_before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        as_before(panic);
        let thread = std::thread::current();
        note(&format!("Thread {} {panic}", thread.name().unwrap_or("without a name")));
    }));
}

/// Writes the reason to a new file and returns its path.
pub fn note(why: &str) -> Option<PathBuf> {
    static NOTES: AtomicU32 = AtomicU32::new(0);
    if NOTES.fetch_add(1, Ordering::Relaxed) >= MOST_NOTES {
        return None;
    }
    let now = local_time();
    let started_as = std::env::args_os().nth(1).map_or("the GUI".to_string(), |word| word.to_string_lossy().into_owned());
    // The runs folder can't be written to if, for example, the program is in a folder such as Program Files.
    for (folder, before) in [(crate::engine::runs_folder(), ""), (std::env::temp_dir(), "mogaki_")] {
        let _ = std::fs::create_dir_all(&folder);
        for nth in 1..100 {
            let which = if nth == 1 { String::new() } else { format!("_{nth}") };
            let path = folder.join(format!("{before}crash_{}{which}.txt", now.in_a_name()));
            match std::fs::File::create_new(&path) {
                Ok(mut file) => {
                    let _ = writeln!(file, "Mogaki {}, {}, started as {started_as}\n{}\n{why}", env!("CARGO_PKG_VERSION"), std::env::consts::OS, now.written());
                    return Some(path);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => break,
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    /// Not a test on its own: the one below runs it in a separate process.
    #[test]
    #[ignore]
    fn a_mistake() {
        crate::engine::keep_runs_in(std::env::var_os("CRASH_TEST_FOLDER").expect("a folder").into());
        super::note_panics();
        for _ in 0..5 {
            let _ = std::thread::spawn(|| panic!("a pretend mistake")).join();
        }
    }

    #[test]
    fn a_panic_leaves_its_reason_in_a_file() {
        let folder = std::env::temp_dir().join(format!("mogaki-crash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let ran = Command::new(std::env::current_exe().unwrap()).args(["--exact", "crash::tests::a_mistake", "--ignored"]).env("CRASH_TEST_FOLDER", &folder).output().unwrap();
        assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stdout));
        let notes: Vec<_> = std::fs::read_dir(&folder).expect("the folder of the runs is made for it").map(|entry| entry.unwrap().path()).collect();
        assert_eq!(notes.len(), 3, "five panics in a row leave three files: {notes:?}");
        for note in &notes {
            let text = std::fs::read_to_string(note).unwrap();
            assert!(note.file_name().unwrap().to_string_lossy().starts_with("crash_20"), "{note:?}");
            assert!(text.contains("a pretend mistake") && text.contains("src/crash.rs:"), "{text}");
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn where_the_folder_of_the_runs_cannot_be_written_the_file_is_in_the_folder_for_temporary_files() {
        let temp = std::env::temp_dir().join(format!("mogaki-crash-elsewhere-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&temp).unwrap();
        // A file is in the way, so the folder of the runs can't be made.
        let in_the_way = temp.join("a-file");
        std::fs::write(&in_the_way, "").unwrap();
        let ran = Command::new(std::env::current_exe().unwrap()).args(["--exact", "crash::tests::a_mistake", "--ignored"]).env("CRASH_TEST_FOLDER", in_the_way.join("runs"))
            .envs(["TMPDIR", "TMP", "TEMP"].map(|name| (name, &temp))).output().unwrap();
        assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stdout));
        let notes: Vec<_> = std::fs::read_dir(&temp).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).filter(|name| name != "a-file").collect();
        assert!(notes.len() == 3 && notes.iter().all(|name| name.starts_with("mogaki_crash_20") && name.ends_with(".txt")), "{notes:?}");
        std::fs::remove_dir_all(&temp).unwrap();
    }
}

//! Checks that the compiled GPU code in the repository was compiled from the sources beside it. The program is built
//! from the compiled files, so a change to a source alone would have no effect.
#![cfg(target_os = "linux")]

use std::path::Path;
use std::process::Command;

#[test]
fn the_compiled_gpu_code_is_that_of_its_sources() {
    for folder in ["gpu", "gpu/core"] {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join(folder);
        let checked = Command::new("sha256sum").args(["--check", "--quiet", "built.sha256"]).current_dir(&folder).output().expect("sha256sum");
        assert!(checked.status.success(), "run {}/build.sh:\n{}", folder.display(), String::from_utf8_lossy(&checked.stdout));
        // And every file is on the list of what was compiled.
        let sums = std::fs::read_to_string(folder.join("built.sha256")).unwrap();
        for file in std::fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().path()).filter(|path| path.is_file()) {
            let name = file.file_name().unwrap().to_string_lossy();
            assert!(["build.sh", "built.sha256"].contains(&name.as_ref()) || sums.lines().any(|line| line.ends_with(&format!("  {name}"))), "{} isn't in built.sha256: run build.sh", file.display());
        }
    }
}

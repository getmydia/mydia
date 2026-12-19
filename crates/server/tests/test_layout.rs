//! Every crate builds its integration tests as one binary, `integration`
//! (`tests/main.rs`, with `autotests = false` in its `Cargo.toml`). One binary
//! per `tests/*.rs` file linked a full copy of the dependencies per file and
//! filled the disk with them. With `autotests = false`, a test file that
//! `tests/main.rs` does not list is never compiled and its tests never run,
//! so this test fails on such a file.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::fs;
use std::path::{Path, PathBuf};

fn crates_with_tests(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !path.is_dir() || name == "target" || name.starts_with('.') {
            continue;
        }
        if path.join("Cargo.toml").is_file() && path.join("tests").is_dir() {
            out.push(path.clone());
        }
        crates_with_tests(&path, out);
    }
}

#[test]
fn integration_tests_are_one_binary() {
    let crates_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut crates = Vec::new();
    crates_with_tests(&crates_dir, &mut crates);

    let mut problems = Vec::new();
    for krate in crates {
        let tests = krate.join("tests");
        let mut files: Vec<String> = fs::read_dir(&tests)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "rs"))
            .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
            .filter(|stem| stem != "main")
            .collect();
        files.sort();
        if files.is_empty() {
            continue;
        }
        let name = krate
            .strip_prefix(&crates_dir)
            .unwrap()
            .display()
            .to_string();
        let cargo = fs::read_to_string(krate.join("Cargo.toml")).unwrap();
        if !cargo.contains("autotests = false")
            || !cargo.contains("[[test]]\nname = \"integration\"\npath = \"tests/main.rs\"")
        {
            problems.push(format!(
                "{name}/Cargo.toml: needs `autotests = false` and a [[test]] named \
                 \"integration\" with path \"tests/main.rs\""
            ));
        }
        let main = fs::read_to_string(tests.join("main.rs")).unwrap_or_default();
        for stem in files {
            let decl = format!("#[path = \"{stem}.rs\"]\nmod {stem};");
            if !main.contains(&decl) {
                problems.push(format!("{name}/tests/main.rs: add `{decl}`"));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "integration test layout:\n{}",
        problems.join("\n")
    );
}

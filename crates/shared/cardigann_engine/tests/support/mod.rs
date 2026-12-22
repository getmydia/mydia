//! Finds and loads the precompiled guest the tests run.

#![allow(clippy::expect_used, clippy::print_stderr, reason = "test support")]

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use mydia_cardigann_engine::Guest;
use sha2::{Digest, Sha256};

/// The guest under test, or `None` (with the reason printed) when this
/// checkout has no compiled file. `MYDIA_REQUIRE_CARDIGANN=1` turns that into
/// a failure, so CI can never pass by skipping.
pub fn guest() -> Option<Guest> {
    match component_path() {
        Ok(path) => {
            let sha256 = sha256_of(&path);
            Some(Guest::load(&path, &sha256).expect("the compiled guest loads"))
        }
        Err(reason) => {
            assert!(
                std::env::var("MYDIA_REQUIRE_CARDIGANN").as_deref() != Ok("1"),
                "the Cardigann guest is required: {reason}"
            );
            eprintln!("skipped, no Cardigann guest: {reason}");
            None
        }
    }
}

pub fn sha256_of(path: &Path) -> String {
    let bytes = fs::read(path).expect("the file is readable");
    let mut hex = String::new();
    for byte in Sha256::digest(bytes) {
        write!(hex, "{byte:02x}").expect("writing to a string");
    }
    hex
}

/// `MYDIA_CARDIGANN_CWASM`, else the only `.cwasm` in `target/cardigann`.
/// Several files there are an error: picking one could test a stale build.
fn component_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("MYDIA_CARDIGANN_CWASM") {
        return Ok(PathBuf::from(path));
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/cardigann");
    let mut found: Vec<PathBuf> = fs::read_dir(&dir)
        .map_err(|error| format!("{}: {error}", dir.display()))?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "cwasm")
        })
        .collect();
    match (found.pop(), found.len()) {
        (Some(path), 0) => Ok(path),
        (None, _) => Err(format!("no .cwasm file in {}", dir.display())),
        (Some(_), others) => Err(format!(
            "{} .cwasm files in {}, set MYDIA_CARDIGANN_CWASM to one",
            others + 1,
            dir.display()
        )),
    }
}

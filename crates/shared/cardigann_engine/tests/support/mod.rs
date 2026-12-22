//! Finds and loads the precompiled guest the tests run.

#![allow(clippy::expect_used, clippy::print_stderr, reason = "test support")]

use std::collections::BTreeMap;
use std::env::consts::{ARCH, OS};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use mydia_cardigann_engine::Guest;
use serde::Deserialize;
use sha2::{Digest, Sha256};

const PIN: &str = "crates/shared/cardigann_guest/ARTIFACT.toml";

/// The guest under test, or `None` (with the reason printed) when this
/// checkout has no compiled file. `MYDIA_REQUIRE_CARDIGANN=1` turns that into
/// a failure, so CI can never pass by skipping.
pub fn guest() -> Option<Guest> {
    let path = guest_file()?;
    let sha256 = sha256_of(&path);
    Some(Guest::load(&path, &sha256).expect("the compiled guest loads"))
}

/// The file [`guest`] loads.
pub fn guest_file() -> Option<PathBuf> {
    match component_path() {
        Ok(path) => Some(path),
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

/// `crates/shared/cardigann_guest/ARTIFACT.toml`: which published files this
/// checkout uses.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub guest: String,
    pub wasmtime: String,
    pub config: u32,
    /// By platform, of the uncompressed file.
    pub sha256: BTreeMap<String, String>,
}

/// `None` when nothing is pinned.
pub fn pin() -> Option<Pin> {
    let text = fs::read_to_string(repo_root().join(PIN)).ok()?;
    Some(toml::from_str(&text).expect("ARTIFACT.toml has the pin's format"))
}

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// `MYDIA_CARDIGANN_CWASM`, else the pinned file for this platform, else (when
/// nothing is pinned) the only `.cwasm` in `target/cardigann`.
fn component_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("MYDIA_CARDIGANN_CWASM") {
        return Ok(PathBuf::from(path));
    }
    let dir = repo_root().join("target/cardigann");
    let Some(pin) = pin() else {
        return only_component_in(&dir);
    };
    let path = dir.join(format!(
        "cardigann-{}-wasmtime{}-cfg{}-{OS}-{ARCH}.cwasm",
        pin.guest, pin.wasmtime, pin.config
    ));
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!(
            "{} is missing, run crates/shared/cardigann_guest/scripts/fetch-cwasm.sh",
            path.display()
        ))
    }
}

/// Several files are an error: picking one could test a stale build.
fn only_component_in(dir: &Path) -> Result<PathBuf, String> {
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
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

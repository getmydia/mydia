//! The committed pin names files this workspace's wasmtime can load.

#![allow(clippy::unwrap_used, reason = "test helpers")]

use std::fs;

use mydia_cardigann_engine::CONFIG_VERSION;

use crate::support;

const HOW_TO_FIX: &str = "Push the branch, run `gh workflow run cardigann-guest.yml \
    --ref <branch> -f publish=true` and commit the ARTIFACT.toml of the release it makes \
    as crates/shared/cardigann_guest/ARTIFACT.toml.";

const PLATFORMS: [&str; 4] = [
    "linux-aarch64",
    "linux-x86_64",
    "macos-aarch64",
    "windows-x86_64",
];

#[test]
fn the_pin_matches_this_workspace() {
    let Some(pin) = support::pin() else {
        panic!("No Cardigann engine is pinned. {HOW_TO_FIX}");
    };
    assert!(
        is_lowercase_hex(&pin.guest, 16),
        "The pinned guest hash is malformed. {HOW_TO_FIX}"
    );
    assert_eq!(
        pin.wasmtime,
        locked_wasmtime(),
        "The pinned engine was compiled with another wasmtime. {HOW_TO_FIX}"
    );
    assert_eq!(
        pin.config, CONFIG_VERSION,
        "The pinned engine was compiled with another configuration. {HOW_TO_FIX}"
    );
    let platforms: Vec<&str> = pin.sha256.keys().map(String::as_str).collect();
    assert_eq!(platforms, PLATFORMS, "{HOW_TO_FIX}");
    for (platform, sha256) in &pin.sha256 {
        assert!(
            is_lowercase_hex(sha256, 64),
            "The checksum for {platform} is malformed. {HOW_TO_FIX}"
        );
    }
}

fn is_lowercase_hex(text: &str, length: usize) -> bool {
    text.len() == length && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn locked_wasmtime() -> String {
    let lock = fs::read_to_string(support::repo_root().join("Cargo.lock")).unwrap();
    let lock: toml::Table = lock.parse().unwrap();
    let versions: Vec<&str> = lock["package"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|package| package["name"].as_str() == Some("wasmtime"))
        .map(|package| package["version"].as_str().unwrap())
        .collect();
    assert_eq!(versions.len(), 1, "one wasmtime version in Cargo.lock");
    versions[0].to_owned()
}

//! Embeds the Flutter web player, so that one binary serves `/player`.
//!
//! `MYDIA_EMBED_PLAYER_DIR` names a finished web build, as the image and the
//! release workflows set it. Without it the table is empty and the server needs
//! `MYDIA_PLAYER_WEB_DIR` at runtime: a development build does not carry 40 MB
//! that change with every player build.
#![allow(
    clippy::print_stdout,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "build script"
)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const DIR_ENV: &str = "MYDIA_EMBED_PLAYER_DIR";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed={DIR_ENV}");

    let mut files = Vec::new();
    if let Some(dir) = std::env::var_os(DIR_ENV).filter(|dir| !dir.is_empty()) {
        let dir = PathBuf::from(dir);
        assert!(
            dir.is_absolute() && dir.join("index.html").is_file(),
            "{DIR_ENV} must be the absolute path of a Flutter web build, got {}",
            dir.display()
        );
        println!("cargo:rerun-if-changed={}", dir.display());
        collect(&dir, "", &mut files);
        // The placeholder build of ci-docker.yml is an index.html alone.
        let bootstrap =
            std::fs::read_to_string(dir.join("flutter_bootstrap.js")).unwrap_or_default();
        let built_for = |renderer: &str| bootstrap.contains(&format!(r#""renderer":"{renderer}""#));
        // A WebAssembly build names both, and one that names neither keeps all.
        if built_for("canvaskit") && !built_for("skwasm") {
            files.retain(|(name, _)| !is_unused_engine(name));
        }
        files.sort();
    }

    let mut table = String::from("&[\n");
    for (name, path) in &files {
        let path = path.to_str().expect("a UTF-8 path");
        writeln!(table, "    ({name:?}, include_bytes!({path:?})),").unwrap();
    }
    table.push_str("]\n");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("player_web_files.rs"), table).expect("write the player table");
}

/// Flutter copies every engine it has into a build, whichever one the app was
/// compiled for. A JavaScript build can only load `canvaskit/canvaskit.*` and, in
/// Chromium, `canvaskit/chromium/`: `skwasm*` and `wimp` run Dart compiled to
/// WebAssembly, and `webparagraph/` needs `preferWebParagraph`, which the player
/// does not set.
fn is_unused_engine(name: &str) -> bool {
    ["skwasm", "wimp", "webparagraph/"].iter().any(|engine| {
        name.strip_prefix("canvaskit/")
            .is_some_and(|file| file.starts_with(engine))
    })
}

/// Every file under `dir` with its `/`-separated name. The engine's debug
/// symbols and Flutter's dotfiles are never requested by the player.
fn collect(dir: &Path, prefix: &str, files: &mut Vec<(String, PathBuf)>) {
    for entry in std::fs::read_dir(dir).expect("read the player build") {
        let path = entry.expect("read the player build").path();
        let file_name = path
            .file_name()
            .unwrap()
            .to_str()
            .expect("a UTF-8 name")
            .to_owned();
        if file_name.starts_with('.') || file_name.ends_with(".symbols") {
            continue;
        }
        let name = format!("{prefix}{file_name}");
        if path.is_dir() {
            collect(&path, &format!("{name}/"), files);
        } else {
            files.push((name, path));
        }
    }
}

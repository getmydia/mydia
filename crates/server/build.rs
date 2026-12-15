//! Makes sure `web/dist` exists so the SPA can be embedded.
//!
//! The real directory is produced by the web build. In debug builds without
//! it, a placeholder is written so the crate (and its tests) still build;
//! release builds fail instead of shipping a placeholder.
#![allow(
    clippy::print_stdout,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "build script"
)]

use std::path::Path;

fn main() {
    let dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/dist");
    // Re-embed (and rerun this script) whenever the web build changes.
    println!("cargo:rerun-if-changed=../../web/dist");
    println!("cargo:rerun-if-changed=build.rs");

    if dist.join("index.html").is_file() {
        return;
    }
    let profile = std::env::var("PROFILE").unwrap_or_default();
    assert!(
        profile != "release",
        "web/dist/index.html is missing: build the SPA (see web/) before a release build"
    );
    std::fs::create_dir_all(dist.join("assets")).expect("create web/dist/assets");
    std::fs::write(
        dist.join("index.html"),
        "<!doctype html><html><head><title>mydia</title></head>\
         <body><div id=\"root\"></div>\
         <script type=\"module\" src=\"/assets/placeholder.js\"></script></body></html>\n",
    )
    .expect("write placeholder index.html");
    std::fs::write(
        dist.join("assets/placeholder.js"),
        "// placeholder: run the web build to replace web/dist\n",
    )
    .expect("write placeholder asset");
}

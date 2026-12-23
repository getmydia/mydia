//! Makes sure `web/dist` exists so the SPA can be embedded.
//!
//! The real directory is produced by the web build. In debug builds without
//! it, a placeholder is written so the crate (and its tests) still build;
//! release builds fail instead of shipping a placeholder. A `dist` that holds
//! a real (partial or failed) build is never overwritten with a placeholder.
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

    let profile = std::env::var("PROFILE").unwrap_or_default();
    let is_placeholder = dist.join("assets/placeholder.js").is_file();
    let has_index = dist.join("index.html").is_file();
    // A debug build leaves the placeholder behind; a release build must not
    // accept it, nor a missing or index-less dist.
    assert!(
        profile != "release" || (has_index && !is_placeholder),
        "web/dist is missing or is the debug placeholder: run `pnpm -C web build` before a release build"
    );
    // A placeholder from before it had a stylesheet is written again.
    if has_index && (!is_placeholder || dist.join("assets/placeholder.css").is_file()) {
        return;
    }
    // Only a missing dist, or one holding nothing but a previous placeholder,
    // gets a placeholder; anything else is a broken real build.
    let is_placeholder_only = match std::fs::read_dir(&dist) {
        Err(_) => true,
        Ok(entries) => {
            entries
                .flatten()
                .all(|e| e.file_name() == "assets" || (is_placeholder && has_index))
                && std::fs::read_dir(dist.join("assets")).map_or(true, |files| {
                    files.flatten().all(|f| {
                        f.file_name() == "placeholder.js" || f.file_name() == "placeholder.css"
                    })
                })
        }
    };
    assert!(
        is_placeholder_only,
        "web/dist exists but has no index.html: run `pnpm -C web build`"
    );
    std::fs::create_dir_all(dist.join("assets")).expect("create web/dist/assets");
    std::fs::write(
        dist.join("index.html"),
        "<!doctype html><html><head><title>mydia</title>\
         <link rel=\"stylesheet\" crossorigin href=\"/assets/placeholder.css\"></head>\
         <body><div id=\"root\"></div>\
         <script type=\"module\" src=\"/assets/placeholder.js\"></script></body></html>\n",
    )
    .expect("write placeholder index.html");
    std::fs::write(
        dist.join("assets/placeholder.js"),
        "// placeholder: run the web build to replace web/dist\n",
    )
    .expect("write placeholder asset");
    std::fs::write(
        dist.join("assets/placeholder.css"),
        ":root { --color-base-content: currentColor; }\n",
    )
    .expect("write placeholder stylesheet");
}

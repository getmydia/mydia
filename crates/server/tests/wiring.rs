//! Every cross-slice hook a slice looks up (`services.get::<dyn Trait>()`)
//! is provided by some feature of the assembled server, unless it is listed
//! in [`OPTIONAL`] or [`NOT_PROVIDED`] with a reason. A hook nobody provides
//! makes the caller silently fall back (usually to doing nothing), which
//! compiles and passes every slice's own tests.
//!
//! The static half of the wiring checks (unread settings, workers nothing
//! enqueues, hook defaults, SIMPLIFIED on verified entries) is in
//! `parity check` (`parity/src/wiring.rs`).
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use mydia_config::LoadOptions;
use mydia_db::harness::{TestDb, backends};
use mydia_server::run;
use regex::Regex;

/// Hooks a slice looks up that are legitimately absent in some
/// configurations: trait name → why.
const OPTIONAL: &[(&str, &str)] = &[
    (
        "DeviceDirectory",
        "provided by remote_access, which is off with ENABLE_REMOTE_ACCESS=false (as in this test); accounts then refuses media tokens",
    ),
    (
        "InstanceIdentity",
        "provided by remote_access, which is off with ENABLE_REMOTE_ACCESS=false (as in this test)",
    ),
    (
        "Fingerprinter",
        "test seam: segment detection uses its built-in ffmpeg fingerprinter unless a test provides one",
    ),
    (
        "OidcTransport",
        "test seam: OIDC uses the outbound HTTP client unless a test provides one",
    ),
    (
        "InstallIdStore",
        "test seam: the update check stores its install id in config_settings unless a test provides one",
    ),
];

/// Hooks no slice provides yet: known gaps. Remove a line when the hook is
/// provided (the test fails while a listed hook is provided).
const NOT_PROVIDED: &[(&str, &str)] = &[];

fn options(db: &TestDb) -> LoadOptions {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().display().to_string();
    std::mem::forget(dir);
    LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::from([
            ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
            (
                "METADATA_RELAY_URL".to_owned(),
                "http://127.0.0.1:9".to_owned(),
            ),
            ("MYDIA_TOOLS_AUTO_PROVISION".to_owned(), "false".to_owned()),
            ("DATABASE_URL".to_owned(), db.url().to_owned()),
            ("PORT".to_owned(), "0".to_owned()),
            ("PHX_IP".to_owned(), "127.0.0.1".to_owned()),
            ("HTTPS_PORT".to_owned(), "0".to_owned()),
            ("MYDIA_DATA_DIR".to_owned(), data_dir),
            (
                "GUARDIAN_SECRET_KEY".to_owned(),
                "e2e-secret-key-that-is-at-least-32-chars".to_owned(),
            ),
            ("SECRET_KEY_BASE".to_owned(), "k".repeat(64)),
        ]),
    }
}

/// Every `.rs` file under `dir`, skipping `tests/`, `benches/`, `examples/`
/// and `target/` directories.
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().unwrap().is_dir() {
            if !matches!(
                name.as_str(),
                "tests" | "benches" | "examples" | "target" | "node_modules"
            ) && !name.starts_with('.')
            {
                rust_files(&path, out);
            }
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("rs"))
        {
            out.push(path);
        }
    }
}

/// Trait name → the first production file that looks it up.
fn looked_up_hooks() -> BTreeMap<String, String> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    rust_files(&crates, &mut files);
    let lookup = Regex::new(r"get::<\s*dyn\s+((?:\w+::)*(\w+))").unwrap();
    let mut out = BTreeMap::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        // Test modules sit at the end of a file.
        let code = text
            .find("#[cfg(test)]")
            .map_or(text.as_str(), |at| &text[..at]);
        for c in lookup.captures_iter(code) {
            out.entry(c[2].to_owned())
                .or_insert_with(|| file.display().to_string());
        }
    }
    out
}

/// The trait name of a provided `dyn` service (`dyn a::b::Trait` → `Trait`).
fn provided_trait(type_name: &str) -> Option<&str> {
    let path = type_name.strip_prefix("dyn ")?;
    let path = path.split(['<', ' ', '+']).next()?;
    path.rsplit("::").next()
}

#[tokio::test]
async fn every_looked_up_hook_is_provided_or_listed() {
    let backend = backends()[0];
    let db = TestDb::empty(backend).await;
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = run(options(&db), async move {
        let _ = rx.await;
    })
    .await
    .unwrap_or_else(|err| panic!("boot failed: {err}"));
    let provided: BTreeSet<&str> = server
        .services
        .provided()
        .iter()
        .filter_map(|name| provided_trait(name))
        .collect();
    let _ = tx.send(());
    server.handle.await.unwrap().unwrap();

    let looked_up = looked_up_hooks();
    assert!(
        looked_up.contains_key("CandidateMatcher"),
        "the lookup scan found nothing; is the source tree where the test expects it?"
    );
    let optional: BTreeMap<&str, &str> = OPTIONAL.iter().copied().collect();
    let missing: BTreeMap<&str, &str> = NOT_PROVIDED.iter().copied().collect();
    let mut problems = Vec::new();
    for (hook, file) in &looked_up {
        let hook = hook.as_str();
        let is_provided = provided.contains(hook);
        if is_provided && missing.contains_key(hook) {
            problems.push(format!(
                "`{hook}` is provided now: remove it from NOT_PROVIDED"
            ));
        }
        if !is_provided && !optional.contains_key(hook) && !missing.contains_key(hook) {
            problems.push(format!(
                "`{hook}` is looked up ({file}) but no feature provides it: provide it, or list it in OPTIONAL or NOT_PROVIDED with a reason"
            ));
        }
    }
    for hook in optional.keys().chain(missing.keys()) {
        if !looked_up.contains_key(*hook) {
            problems.push(format!(
                "`{hook}` is listed but nothing looks it up any more: remove it"
            ));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn provided_trait_names_are_the_last_path_segment() {
    assert_eq!(
        provided_trait("dyn mydia_library::scan::CandidateMatcher"),
        Some("CandidateMatcher")
    );
    assert_eq!(provided_trait("dyn a::Hook + Send"), Some("Hook"));
    assert_eq!(provided_trait("mydia_jobs::Jobs"), None);
}

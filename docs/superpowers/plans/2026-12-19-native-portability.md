# Native portability (macOS and Windows) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The workspace (minus the relay) builds, passes its tests and behaves correctly on macOS arm64 and Windows x64, with Linux behaviour unchanged.

**Architecture:** A new `mydia_core::paths` module is the one crossing point between stored `/`-separated path strings and native `PathBuf`s; entry points convert with it. Unix-only APIs are replaced by portable ones or gated with `cfg`, each gap marked `SIMPLIFIED`. Two new CI jobs run clippy and nextest on `macos-14` and `windows-latest`.

**Tech Stack:** Rust (workspace toolchain from `rust-toolchain.toml`), `same-file` 1.0 (already in `Cargo.lock`), `hostname` crate, GitHub Actions.

**Spec:** `docs/superpowers/specs/2026-12-19-native-portability-design.md`

## Global Constraints

- Targets: macOS arm64 (`macos-14`), Windows x64 (`windows-latest`); Linux behaviour, Linux CI and `parity check` unchanged.
- Stored paths (`library_paths.path`, `media_files.relative_path`, local download and path-mapping prefixes) use `/` on every OS; remote download-client paths stay verbatim.
- `to_stored` / `to_native` are the identity on Unix. Never change a Unix code path's observable output.
- Defaults (`mydia_dev.db`, `priv/data`, `/data/downloads`, `/config/rqbit`, `/config/gluetun`) are unchanged in this plan.
- Unix-only tests are gated with `#[cfg(unix)]` on the test, never by deleting assertions.
- Every simplification off Linux carries `// SIMPLIFIED(<ledger surface id or slice>): ...` and the ledger entry's notes start the matching sentence with `SIMPLIFIED:` (AGENTS.md "Simplified code").
- Windows checks run only in CI (`test-windows`); Linux developers verify Windows-only code by `cargo check --target x86_64-pc-windows-gnu` when that target is installed, otherwise by pushing.

## Review Focus

1. **A filename containing `\` on Linux** (legal there) must be stored and found unchanged: `to_stored` is the identity on Unix. Test in Task 1 (`unix_backslash_is_kept`).
2. **A Windows root entered with a trailing separator or lowercase drive** (`d:\Media\TV\`) must still match files under `D:/Media/TV`. Test in Task 1 (`windows_relative_ignores_drive_case_and_trailing_sep`).
3. **A Linux/Elixir database whose root is `/media/tv` opened on Windows** must not crash scans or playback; files resolve as missing until the root is edited. Test in Task 3 (`absolute_path_keeps_foreign_root_on_windows`).
4. **ffmpeg installed as `ffmpeg.EXE` (upper-case extension) or only `PATHEXT` listing `.exe` in lower case** must be found. Test in Task 2 (`finds_tool_with_pathext_case_insensitively`).
5. **A cross-volume import/move on Windows** (`C:` to `D:`) must copy, not fail on a rename; same-volume must still rename. Test in Task 5 (`same_filesystem_compares_volume_prefix`).

---

### Task 0: macOS and Windows CI jobs (expected red)

**Files:**
- Modify: `.github/workflows/ci.yml` (two jobs; they override `defaults.run.shell` with `bash`)

**Interfaces:** none. Every later task verifies its Windows tests through these jobs.

- [ ] **Step 1: Add the jobs**

```yaml
  test-macos:
    runs-on: macos-14
    defaults: { run: { shell: bash } }
    env: { MYDIA_REQUIRE_FFMPEG: "1" }
    steps:
      - uses: actions/checkout@v4
      - run: rustup show            # installs the toolchain from rust-toolchain.toml
      - uses: taiki-e/install-action@nextest
      - run: brew install ffmpeg
      - run: cargo clippy --workspace --all-targets --exclude mydia-relay -- -D warnings
      - run: cargo nextest run --workspace --exclude mydia-relay --profile ci
  test-windows:
    runs-on: windows-latest
    defaults: { run: { shell: bash } }
    env: { MYDIA_REQUIRE_FFMPEG: "1" }
    steps:  # same as macOS, with `choco install ffmpeg -y` instead of brew
```
Add `Swatinem/rust-cache@v2` to both. No Postgres, Redis or Node. Exclude `mydia-parity` too if it fails for reasons unrelated to the server (note why in a YAML comment).

- [ ] **Step 2: Open a draft PR** from the branch; both jobs run and are expected to fail (the compile errors in `tools.rs` and `fingerprint.rs`). The existing `rust` job stays green.
- [ ] **Step 3: Commit** `ci: run clippy and tests on macOS and Windows`

---

### Task 1: `mydia_core::paths`

**Files:**
- Create: `crates/kernel/core/src/paths.rs`
- Modify: `crates/kernel/core/src/lib.rs` (add `pub mod paths;`)
- Test: unit tests in `paths.rs` (`#[cfg(test)] mod tests`, with `#[cfg(windows)]` / `#[cfg(unix)]` sub-blocks)

**Interfaces:**
- Produces:
  - `pub fn to_stored(path: &Path) -> String`: Windows: `\` → `/`; strips `\\?\` (and `\\?\UNC\server\share` → `//server/share`). Unix: `path.to_string_lossy().into_owned()`.
  - `pub fn to_native(stored: &str) -> PathBuf`: Windows: `/` → `\`. Unix: `PathBuf::from(stored)`.
  - `pub fn absolute(root: &str, relative: &str) -> String`: `to_stored(&to_native(root).join(relative.trim_start_matches('/')))`. Does not handle `s3://` (callers do).
  - `pub fn relative(path: &str, root: &str) -> String`: `path` with `root` stripped (no leading `/`), or `path` unchanged when outside `root`. Windows: compares after `to_stored` on both, drive letter case-insensitive, trailing `/` on root ignored; result uses `/`. Unix: `Path::strip_prefix` exactly as `scan/walk.rs::relative` today.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn absolute_ignores_leading_slash() { assert_eq!(absolute("/media/tv", "/Show/a.mkv"), "/media/tv/Show/a.mkv"); }
#[test] fn relative_strips_root_or_returns_path() {
    assert_eq!(relative("/media/tv/Show/a.mkv", "/media/tv/"), "Show/a.mkv");
    assert_eq!(relative("/other/a.mkv", "/media/tv"), "/other/a.mkv");
}
#[cfg(unix)] #[test] fn unix_backslash_is_kept() {
    assert_eq!(to_stored(Path::new("/m/a\\b.mkv")), "/m/a\\b.mkv");
    assert_eq!(to_native("/m/a\\b.mkv"), PathBuf::from("/m/a\\b.mkv"));
}
#[cfg(windows)] #[test] fn windows_to_stored_uses_forward_slashes() {
    assert_eq!(to_stored(Path::new(r"D:\Media\TV\a.mkv")), "D:/Media/TV/a.mkv");
    assert_eq!(to_stored(Path::new(r"\\?\D:\Media")), "D:/Media");
    assert_eq!(to_stored(Path::new(r"\\?\UNC\nas\share\x")), "//nas/share/x");
    assert_eq!(to_native("D:/Media/TV"), PathBuf::from(r"D:\Media\TV"));
}
#[cfg(windows)] #[test] fn windows_absolute_and_relative() {
    assert_eq!(absolute("D:/Media/TV", "Show/a.mkv"), "D:/Media/TV/Show/a.mkv");
    assert_eq!(relative(r"D:\Media\TV\Show\a.mkv", "D:/Media/TV"), "Show/a.mkv");
}
#[cfg(windows)] #[test] fn windows_relative_ignores_drive_case_and_trailing_sep() {
    assert_eq!(relative("D:/Media/TV/Show/a.mkv", r"d:\Media\TV\"), "Show/a.mkv");
    assert_eq!(relative("E:/x/a.mkv", "D:/Media"), "E:/x/a.mkv");
}
```

- [ ] **Step 2: Run, expect compile failure** — `cargo nextest run -p mydia-core paths` → `cannot find function`.
- [ ] **Step 3: Implement the four functions** in `paths.rs` with `#[cfg(windows)]`/`#[cfg(not(windows))]` bodies as specified. Windows `relative` compares segment-wise (split on `/`, drop empty trailing), first segment with `eq_ignore_ascii_case`, the rest exactly.
- [ ] **Step 4: Run** `cargo nextest run -p mydia-core paths` → PASS (Unix tests); `cargo clippy -p mydia-core --all-targets -- -D warnings` clean.
- [ ] **Step 5: Commit** `feat(core): add paths module for stored/native path conversion`

---

### Task 2: Portable tool lookup

**Files:**
- Modify: `crates/kernel/media/src/tools.rs:119-130` (`find_on_path`, `is_executable`)
- Modify: `crates/features/library/src/segments/fingerprint.rs:48-58` (`executable()`)
- Test: unit tests in `tools.rs`

**Interfaces:**
- Produces: `pub fn find_tool(name: &str) -> Option<PathBuf>` in `mydia_media` (re-exported at crate root), reading `PATH` (and `PATHEXT` on Windows) from the process environment. `find_on_path(name)` becomes `find_tool(name).ok_or(MediaError::ToolMissing(name))`. Also `fn find_tool_in(name: &str, path: &OsStr, pathext: Option<&OsStr>) -> Option<PathBuf>` (crate-private, for tests).
- Consumes: nothing.

- [ ] **Step 1: Write the failing tests** (use `tempfile` dirs; never mutate the process env)

```rust
#[cfg(unix)] #[test] fn finds_executable_and_skips_non_executable() {
    // dir a: "ffmpeg" mode 0o644; dir b: "ffmpeg" mode 0o755 → returns b/ffmpeg
}
#[cfg(windows)] #[test] fn finds_tool_with_pathext() {
    // dir: "ffmpeg.exe"; find_tool_in("ffmpeg", dir, Some(".COM;.EXE")) == Some(dir/ffmpeg.exe)
}
#[cfg(windows)] #[test] fn finds_tool_with_pathext_case_insensitively() {
    // dir: "ffmpeg.EXE"; pathext ".exe" → found (Windows FS is case-insensitive; assert is_some)
}
#[cfg(windows)] #[test] fn missing_pathext_defaults() {
    // pathext None → default ".COM;.EXE;.BAT;.CMD" finds "fpcalc.exe"
}
```

- [ ] **Step 2: Run** `cargo nextest run -p mydia-media find_tool` → FAIL (not defined).
- [ ] **Step 3: Implement `find_tool` / `find_tool_in`.** Unix: today's check (regular file, `mode & 0o111 != 0`). Windows: for each dir, try `dir.join(name)` if `name` already has an extension, then `dir.join(format!("{name}{ext}"))` for each `PATHEXT` entry; first `is_file()` wins. Replace `fingerprint.rs::executable()` with `mydia_media::find_tool("fpcalc")`, keeping its `SIMPLIFIED` comment.
- [ ] **Step 4: Run** `cargo nextest run -p mydia-media -p mydia-library` → PASS.
- [ ] **Step 5: Commit** `feat(media): portable tool lookup with PATHEXT on Windows`

---

### Task 3: Library path helpers and entry points

**Files:**
- Modify: `crates/features/library/src/scan/walk.rs:136-157` (`absolute`, `relative` delegate to `mydia_core::paths` after their `s3://` branches)
- Modify: `crates/features/library/src/files.rs:243-249` (`absolute_path` returns `paths::to_native(&paths::absolute(root, relative))`)
- Modify: every site in `crates/features/library/src` that turns a filesystem `Path`/`PathBuf`/`DirEntry` into a `String` that is stored, compared with a stored path or returned over the API: replace `to_string_lossy()`/`display().to_string()` with `paths::to_stored`. Start from `rg -n 'to_string_lossy|display\(\)\.to_string\(\)' crates/features/library/src` (91 hits); leave log/format-only uses alone. Filesystem calls on stored strings take `paths::to_native(..)`.
- Modify: `crates/features/library/src/entities/media_files.rs:104` (`ActiveModelBehavior::before_save`)
- Test: `crates/features/library/src/files.rs` tests; new `crates/features/library/tests/windows_paths.rs`

**Interfaces:**
- Consumes: Task 1 `to_stored`, `to_native`, `absolute`, `relative`.
- Produces: no new public API. Invariant later tasks rely on: on Windows, no `media_files.relative_path` written by the library contains `\`.

- [ ] **Step 1: Write the failing tests**

```rust
// files.rs
#[cfg(windows)] #[test] fn absolute_path_keeps_foreign_root_on_windows() {
    assert_eq!(absolute_path(Some("/media/tv"), Some("/Show/a.mkv")), Some(PathBuf::from(r"\media\tv\Show\a.mkv")));
}
// tests/windows_paths.rs (#![cfg(windows)])
// scan_stores_forward_slash_relative_paths: temp library dir with Show\S01\a.mkv (synth via
// mydia_media test-support or a zero-byte .mkv if the scan accepts it), library root saved as
// the native temp path; after a scan every media_files.relative_path == "Show/S01/a.mkv".
// organizer_moves_file_with_forward_slash_paths: rename via organizer; row updated with "/" path
// and file exists at the native location.
```

- [ ] **Step 2: Run** on Linux `cargo nextest run -p mydia-library` (Unix tests still pass); the Windows tests fail in CI until Step 3.
- [ ] **Step 3: Implement.** Delegate the helpers; convert the entry points: `scan/walk.rs` (found files), `maintenance/sidecars.rs`, `maintenance/move_item.rs`, `maintenance/organizer.rs`, `imports/media_import/placement.rs`, `trash/store.rs`, `posters.rs`, the import file browser. Add `before_save` to `media_files::ActiveModel`: `#[cfg(windows)] debug_assert!` that a set `relative_path` contains no `\`.
- [ ] **Step 4: Run** `cargo nextest run -p mydia-library` and `cargo clippy -p mydia-library --all-targets -- -D warnings` → PASS on Linux; push and confirm `windows_paths` passes in `test-windows` (Task 0's job; other Windows failures may remain until Task 8).
- [ ] **Step 5: Commit** `fix(library): store forward-slash paths on Windows`

---

### Task 4: Settings and downloads path input

**Files:**
- Modify: `crates/features/settings/src/library_paths.rs:978-1060` (`create`, `update`: normalize `input.path` before validation and save)
- Modify: `crates/features/downloads/src/path_mapping.rs` (`validate_prefixes`, `apply_mapping` inputs for local prefixes), `crates/features/downloads/src/built_in.rs` (local save paths), and the 27 `to_string_lossy` sites in `crates/features/downloads/src` that produce local stored paths
- Modify: `crates/features/streaming/src` and `crates/features/subtitles/src` sites (17 + 9) that build local paths from stored strings: use `paths::to_native`
- Test: `crates/features/settings/tests/library_paths.rs`, `path_mapping.rs` unit tests

**Interfaces:**
- Consumes: Task 1.
- Produces: `library_paths.path` saved via `paths::to_stored(Path::new(input))` (identity on Unix).

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(windows)] #[tokio::test] async fn library_path_saved_with_forward_slashes() {
    // create a library path with input r"<tempdir>\TV"; stored path == to_stored(tempdir) + "/TV"
}
#[cfg(windows)] #[test] fn mapping_accepts_windows_local_prefix() {
    assert_eq!(apply_mapping("/downloads/complete/Movie.mkv", "/downloads/complete", r"D:\Torrents").unwrap(), "D:/Torrents/Movie.mkv");
}
```

- [ ] **Step 2: Run** on Linux `cargo nextest run -p mydia-settings -p mydia-downloads` → existing pass; Windows tests fail in CI.
- [ ] **Step 3: Implement** normalization at save and mapping (local side only; the remote client side stays verbatim, so `validate_prefixes`'s remote argument is untouched). Streaming/subtitles: wrap filesystem opens of stored strings in `to_native`.
- [ ] **Step 4: Run** the same crates' tests + clippy → PASS on Linux; CI Windows green for these tests.
- [ ] **Step 5: Commit** `fix(settings,downloads): normalize local path input to forward slashes`

---

### Task 5: Same-file and same-volume checks off Unix

**Files:**
- Modify: `crates/features/library/src/imports/media_import/placement.rs:1215-1246`, `trash/store.rs:129-141`, `maintenance/organizer.rs:156-170, 381-400`, `maintenance/move_item.rs:427-450` (the `#[cfg(not(unix))]` bodies)
- Modify: `crates/features/library/Cargo.toml` (`same-file = "1"` under `[target.'cfg(not(unix))'.dependencies]`; add to workspace deps)
- Create: `crates/features/library/src/fs_identity.rs` (shared helpers)

**Interfaces:**
- Produces (`pub(crate)` in `fs_identity`):
  - `fn same_file(a: &Path, b: &Path) -> bool` — Unix: `ino` + `dev` equal (today's logic); other: `same_file::is_same_file(a, b).unwrap_or(false)`.
  - `fn same_volume(a: &Path, b: &Path) -> bool` — Unix: `dev` equal; other: first `Component::Prefix` of the canonicalized paths equal (drive letter case-insensitive, UNC server+share exact); `false` if either fails to canonicalize.
  The four modules call these instead of their local `cfg` pairs.

- [ ] **Step 1: Write the failing tests** (in `fs_identity.rs`)

```rust
#[test] fn same_file_true_for_hardlink_false_for_copy() { /* temp dir: a, hard_link(a,b), copy(a,c) */ }
#[test] fn same_volume_true_within_tempdir() { /* two files in one tempdir */ }
#[cfg(windows)] #[test] fn same_filesystem_compares_volume_prefix() {
    assert!(!same_volume_prefix(Path::new(r"C:\a"), Path::new(r"D:\b")));
    assert!(same_volume_prefix(Path::new(r"c:\a"), Path::new(r"C:\b")));
}
```
(`same_volume_prefix` is the pure prefix comparison `same_volume` uses after canonicalizing.)

- [ ] **Step 2: Run** `cargo nextest run -p mydia-library fs_identity` → FAIL (module missing).
- [ ] **Step 3: Implement** and switch the four modules; `hardlink_blocker` off Unix returns `"link_refused"` when `same_volume`, else `"different_filesystems"`, matching the Unix branch.
- [ ] **Step 4: Run** `cargo nextest run -p mydia-library` → PASS on Linux; Windows tests green in CI.
- [ ] **Step 5: Commit** `fix(library): real same-file and same-volume checks on Windows`

---

### Task 6: Hostname and mount table off Linux

**Files:**
- Modify: `crates/features/library/src/imports/runs.rs:1232-1240` (`local_node_name`)
- Modify: `crates/features/downloads/src/path_mapping.rs:465-500` (`search_roots`), and the storage summary's mount read in `crates/features/library/src/storage_summary.rs` if it reads `/proc/mounts`
- Modify: workspace + library `Cargo.toml` (`hostname = "0.4"`)
- Modify: `parity/` ledger entries for the surfaces of `search_roots` and the storage summary (notes gain a `SIMPLIFIED:` sentence)

**Interfaces:**
- Produces: `local_node_name()` unchanged signature. Order: `HOSTNAME` env; on Linux `/proc/sys/kernel/hostname` then `/etc/hostname`; elsewhere `hostname::get()`; same trim/whitespace filter; fallback `"mydia"`.

- [ ] **Step 1: Write the failing test**

```rust
#[cfg(not(target_os = "linux"))] #[test] fn node_name_is_machine_name_off_linux() {
    // with HOSTNAME unset in a child-free way: call the inner fn that takes the env value as an arg
    assert_eq!(node_name_from(None), hostname::get().unwrap().to_string_lossy().trim());
}
#[cfg(not(target_os = "linux"))] #[test] fn search_roots_empty_without_proc_mounts() { assert!(search_roots(None).is_empty()); }
```
Factor `local_node_name` into `node_name_from(env: Option<String>) -> String` so the test does not touch the process env.

- [ ] **Step 2: Run** Linux tests → still pass (new tests are cfg'd out); verify with `cargo nextest run -p mydia-library node_name`.
- [ ] **Step 3: Implement**; gate `/proc/mounts` reads with `#[cfg(target_os = "linux")]`, returning empty elsewhere, each with `// SIMPLIFIED(<surface>): no mount table off Linux; a full port reads getmntinfo (macOS) / GetLogicalDriveStrings (Windows).` Update the ledger notes. Run `cargo run -p mydia-parity -- check` (without `--junit`) to confirm the ledger still parses and wiring passes.
- [ ] **Step 4: Run** `cargo nextest run -p mydia-library -p mydia-downloads` → PASS.
- [ ] **Step 5: Commit** `fix(library,downloads): portable hostname, no mount table off Linux`

---

### Task 7: VPN reports `unsupported_platform` off Linux; software transcoding test

**Files:**
- Modify: `crates/features/vpn/src/preflight.rs` (`PreflightReason::UnsupportedPlatform`, code `"unsupported_platform"`, add to `ALL` (now 7))
- Modify: `crates/features/vpn/src/gate.rs:240-251` (`preflight`: off Linux return `Err(Reason::new("unsupported_platform"))` before reading the file)
- Modify: `crates/features/vpn/src/status.rs` (`describe_known`: `"unsupported_platform" => "The built-in VPN needs the Linux container image. It is not available on this operating system."`)
- Modify: `crates/features/streaming/src/hls/hwaccel.rs` tests
- Modify: SPA only if it maps reason codes to text (check `rg unsupported_platform\|missing_net_admin web/src`); add the code there with the same message via `t()`.

**Interfaces:**
- Produces: reason code `unsupported_platform` on every VPN status surface off Linux.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn unsupported_platform_has_code_and_message() {
    assert_eq!(PreflightReason::UnsupportedPlatform.code(), "unsupported_platform");
    assert!(describe_known(&Reason::new("unsupported_platform")).unwrap().contains("Linux container"));
}
#[cfg(not(target_os = "linux"))] #[test] fn gate_preflight_is_unsupported_off_linux() {
    assert_eq!(Gate::preflight(tempdir.path()).unwrap_err().code, "unsupported_platform");
}
// hwaccel.rs
#[cfg(not(target_os = "linux"))] #[tokio::test] async fn auto_mode_is_software_off_linux() {
    let caps = probe(&SystemRunner, &ProbeConfig { mode: Mode::Auto, device: None }).await;
    assert!(caps.backend.is_none());
}
```

- [ ] **Step 2: Run** `cargo nextest run -p mydia-vpn` → FAIL (variant missing).
- [ ] **Step 3: Implement** as listed. Keep the `ALL` doc comment accurate (it mirrors Elixir's `reasons/0`; note the extra variant with `// SIMPLIFIED(vpn): Elixir has no native builds; unsupported_platform is a port-only reason.`).
- [ ] **Step 4: Run** `cargo nextest run -p mydia-vpn -p mydia-streaming` → PASS; if the SPA changed, `pnpm -C web lint && pnpm -C web test`.
- [ ] **Step 5: Commit** `feat(vpn): report unsupported_platform off Linux`

---

### Task 8: File modes and Unix-only tests

**Files:**
- Modify: `crates/features/remote_access/src/certificates.rs:153,217`, `remote_access/src/host.rs:131`, `vpn/src/settings_file.rs:182-220` — add `// SIMPLIFIED(<slice>): Windows has no mode bits; the file is created with the default ACL. A full port sets an owner-only ACL.` next to each existing `cfg(unix)` mode block
- Modify (gate with `#[cfg(unix)]` on the test fn or a `#[cfg(unix)] mod`): `crates/features/library/tests/delete.rs:589`, `crates/features/library/tests/export_and_posters.rs:509`, `crates/features/settings/tests/library_paths.rs:226`, `crates/features/streaming/tests/downloads.rs:15`, `crates/server/tests/library_api.rs:517`, plus any test the Windows/macOS run in Task 9 shows using Unix-only APIs or hard-coded `/tmp`
- Modify: hard-coded `/tmp` in tests → `tempfile`/`std::env::temp_dir()`

**Interfaces:** none.

- [ ] **Step 1:** Run `cargo check --workspace --all-targets --exclude mydia-relay --target x86_64-pc-windows-gnu` if the target is available (`rustup target list --installed`); otherwise rely on Task 0's CI jobs. Expected before this task: errors in the files above.
- [ ] **Step 2:** Gate each Unix-only test; move module-level `use std::os::unix::...` imports into the gated item.
- [ ] **Step 3:** Add the `SIMPLIFIED` markers; update the matching ledger notes with a `SIMPLIFIED:` sentence; `cargo run -p mydia-parity -- check` passes.
- [ ] **Step 4:** `cargo nextest run --workspace` on Linux → PASS (nothing gated away on Linux).
- [ ] **Step 5: Commit** `test: gate Unix-only tests; mark Windows file-mode gaps`

---

### Task 9: Green macOS and Windows runs, docs

**Files:**
- Modify: `README.md` (short "Building on macOS and Windows" section), `AGENTS.md` (path rule under "Slice rules" or a new "Paths" section; the two CI jobs under "Tests")

**Interfaces:** none.

- [ ] **Step 1: Read both jobs' failures on the draft PR** (the jobs exist since Task 0). Fix each failure in the task that owns its file (path conversion → Task 3/4 rules, Unix-only API → Task 8 rules, third-party build failure → pin or feature-gate and record it in the spec's section 7). Repeat until both jobs are green. Each fix is its own commit naming the failing test.
- [ ] **Step 2: Write the docs.** README: rustup, ffmpeg on `PATH` (brew / choco or winget), `cargo run -p mydia-server -- serve`; devenv is Linux only. AGENTS.md: "Stored paths use `/` on every OS; convert at the filesystem boundary with `mydia_core::paths::{to_stored, to_native}`; never store `to_string_lossy()` of a native path."
- [ ] **Step 3: Verify.** Both new jobs green; existing `rust` job green; `cargo fmt --check` clean.
- [ ] **Step 4: Manual check** (success criterion 5): on a Mac and a Windows machine, `cargo run --release -p mydia-server -- serve` with a temp `DATABASE_PATH`, add a local library, scan, play a file in the SPA, force a transcode (`/player` or the HLS route with an incompatible codec). Record the outcome in the PR description.
- [ ] **Step 5: Commit** `docs: native build notes and path rule`

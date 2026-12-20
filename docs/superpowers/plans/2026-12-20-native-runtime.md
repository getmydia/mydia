# Native runtime (macOS and Windows), Part 2 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The server resolves one per-OS data root, registers itself as the OS service (`mydia service`), and provisions pinned ffmpeg/ffprobe/fpcalc builds at boot, with admin status and retry, while Linux behaviour is unchanged.

**Architecture:** `mydia_config::data_root` resolves the data root from the environment map before any database exists and feeds certificates, keypair, SQLite default (macOS/Windows only) and tools. `mydia_media` gains a process-wide `ToolLookup` (setting > `<data root>/tools` > `PATH`) and a lazy `SegmentDetector` resolution; the streaming command runners call `find_tool` too. The `system` slice owns the four `tools.*` settings, the pinned manifest, a streaming download helper on `mydia-net`, the `ToolsProvisioner` service, and the admin tools endpoints; the SPA gets settings and status sections. `mydia service` in `crates/server/src/cli.rs` writes a launchd plist on macOS and uses `windows-service` on Windows; a hidden `--windows-service` flag runs the SCM dispatcher.

**Tech Stack:** Rust (workspace toolchain from `rust-toolchain.toml`), `windows-service` (target Windows only), `tar` 0.4, `zip` 9 (`deflate-flate2`), `flate2`, `sha2`, `mydia-net` (`reqwest` `stream` feature), `launchctl` subprocess on macOS, React/TanStack Query in `web/`.

**Spec:** `docs/superpowers/specs/2026-12-20-native-runtime-design.md`

## Global Constraints

- Linux defaults are unchanged: `priv/data`, relative `mydia_dev.db`, `/data/downloads`, `/config/rqbit`, `/config/gluetun`. `to_stored`/`to_native` (Part 1) remain the only path boundary; settings values for tool paths are stored paths converted with `to_native` at use.
- No test reaches the network or registers a real OS service. Provisioner tests use a local axum server and generated archives; service tests test pure rendering and the unsupported-platform path.
- Every `utoipa::path` has a globally unique `<slice>_<verb>_<noun>` operation id (`system_get_tools`, `system_retry_tools`).
- New settings are declared as `SettingDef` consts in `crates/features/system/src/settings.rs`, returned from `defs()`, and added to the exact table in `crates/server/src/features.rs::registers_every_phase_1_setting`.
- Windows-only code is behind `#[cfg(windows)]` / target dependencies and is proven by the `native` Windows CI job. Unit tests for pure platform logic run everywhere.
- Never store or log download bodies, secrets or full URLs with credentials; error strings name the tool and reason.
- After changing a Rust handler or OpenAPI schema, run `pnpm -C web gen:api` and commit `web/src/api/schema.d.ts`.
- Update `crates/features/library/PARITY.toml` and `crates/features/library/AGENTS.md` when the `fpcalc` PATH-only simplification is removed.

## Review Focus

1. **Data root precedence:** `MYDIA_DATA_DIR` > `--data-dir` (sets the env before load) > per-OS default; empty `MYDIA_DATA_DIR` is unset. On Linux the defaults stay `priv/data` and relative `mydia_dev.db`. Test per OS (`data_root_*`, `bootstrap`).
2. **Tool lookup precedence:** explicit setting > provisioned `<data root>/tools/<binary>` > `PATH`; a non-executable or missing setting falls through; no configured lookup reproduces today's PATH-only behaviour. Test with temp dirs (`find_tool_*`).
3. **Late provisioning:** `SegmentDetector` built before tools arrive resolves tools on each analysis; `with_tools` still overrides (including `None`). Streaming's `SystemRunner`/tonemap resolve `ffmpeg` via `find_tool`.
4. **Provisioner safety:** a download whose SHA-256 differs is rejected before extraction; only expected basenames are extracted (a `../evil` entry is ignored); partial files are renamed atomically; Windows binaries get `.exe`; failure does not fail boot.
5. **Service lifecycle:** `service stop` on macOS unloads the plist (`bootout`) so `KeepAlive` cannot restart it; Windows Stop signals the server shutdown future and the dispatcher reports `StopPending` then `Stopped`; `service` on Linux exits non-zero with the unsupported message.
6. **API and SPA parity:** `GET /api/v1/system/tools` and `POST /api/v1/system/tools/retry` require admin; `registers_every_phase_1_setting` count and rows match; `settings` `display_category` includes `tools`; SPA settings/status pages render the new sections and pass Biome/Vitest/build.

---

### Task 1: Data root, derived defaults and `--data-dir`

**Files:**
- Create: `crates/kernel/config/src/data_root.rs`
- Modify: `crates/kernel/config/src/lib.rs` (export `data_root`; add `Config::data_root`)
- Modify: `crates/kernel/config/src/database.rs` (`resolve_url`: macOS/Windows default under data root)
- Modify: `crates/features/remote_access/src/certificates.rs` (`data_dir`)
- Modify: `crates/features/remote_access/src/host.rs` (`HostSettings::from_config`)
- Modify: `crates/server/src/main.rs` (global `--data-dir`; `load_options(config, data_dir)`)
- Test: `crates/kernel/config/src/data_root.rs` unit tests; `crates/kernel/config/tests/bootstrap.rs`; `crates/features/remote_access/tests/host.rs`; `crates/server/tests/cli.rs`

**Interfaces:**
- Produces:
  - `pub fn data_root(env: &HashMap<String, String>) -> PathBuf`: `MYDIA_DATA_DIR` non-empty; else macOS `$HOME/Library/Application Support/mydia`; else Windows `%ProgramData%\mydia` (case-insensitive env key lookup); else `priv/data`. Empty/missing platform variables fall back to `priv/data`.
  - `impl Config { pub fn data_root(&self) -> PathBuf }` using `self.layers.env`.
  - `mydia_config::DatabaseConfig::resolve_url`: when `DATABASE_PATH` unset, no Postgres, and `self.path == PathBuf::from("mydia_dev.db")`, on `#[cfg(any(target_os = "macos", windows))]` use `data_root(env).join("mydia_dev.db")`; Linux unchanged.
  - CLI `--data-dir` global option: inserts `MYDIA_DATA_DIR` into `LoadOptions.env` before `load_options` (applies to serve/user/plugin/service/openapi; openapi ignores env).
  - `remote_access::certificates::data_dir(&Config)` returns `config.data_root()`; `HostSettings::from_config` default keypair is `data_root(env).join("p2p_keypair.bin")`.

- [ ] **Step 1: Write failing tests.** In `data_root.rs`, unit tests for env override, empty override ignored, macOS/Windows/Linux expectations gated by `#[cfg]`, and missing platform-variable fallback. Update `bootstrap.rs` to expect the Linux relative path and, gated to macOS/Windows, `data_root(env).join("mydia_dev.db")`; add a test with `MYDIA_DATA_DIR`. Update `host.rs` tests: with no env, default keypair is `data_root(&env).join("p2p_keypair.bin")`; `priv/data` on Linux. Add CLI test that `--data-dir <temp>` is used (e.g., server status/database path or `mydia serve` binding? Use a CLI-visible path like `service`/`openapi`? The simplest: `mydia service` unsupported still not; test `mydia user list` with no `DATABASE_URL` and `--data-dir <temp>` creates `<temp>/mydia_dev.db` on macOS/Windows or passes `MYDIA_DATA_DIR` to config; on Linux default DB stays CWD, so test data root through a new `Config` unit test and at least assert clap accepts `--data-dir` globally).
- [ ] **Step 2: Run, expect failures** `cargo nextest run -p mydia-config data_root` → module/function missing; on macOS/Windows bootstrap tests fail as expected.
- [ ] **Step 3: Implement** `data_root`, `Config::data_root`, database default, remote_access consumers, CLI option. Keep Linux code paths unchanged. Update module docs in `certificates.rs` and `host.rs`.
- [ ] **Step 4: Run** `cargo nextest run -p mydia-config -p mydia-remote-access` and `cargo clippy -p mydia-config -p mydia-remote-access --all-targets -- -D warnings` → PASS.
- [ ] **Step 5: Commit** `feat(config): resolve one per-OS data root`

---

### Task 2: Tool lookup precedence and lazy consumers

**Files:**
- Modify: `crates/kernel/media/src/tools.rs`, `crates/kernel/media/src/lib.rs`
- Modify: `crates/features/library/src/segments/mod.rs`
- Modify: `crates/features/streaming/src/hls/hwaccel.rs`, `crates/features/streaming/src/hls/tonemap.rs`
- Modify: `crates/features/library/src/segments/fingerprint.rs` (remove the PATH-only `SIMPLIFIED` comment), `crates/features/library/PARITY.toml`, `crates/features/library/AGENTS.md`
- Test: unit tests in `tools.rs`, `segments/mod.rs` (or existing `segments_detection` test)

**Interfaces:**
- Produces in `mydia_media`:
  - `pub enum ToolName { Ffmpeg, Ffprobe, Fpcalc }` with `as_str(&self) -> &'static str`, `binary_name(&self) -> &'static str` (`ffmpeg.exe` etc. on Windows), `from_name(&str) -> Option<Self>`.
  - `pub struct ToolLookup { pub tools_dir: PathBuf, pub ffmpeg: Option<PathBuf>, pub ffprobe: Option<PathBuf>, pub fpcalc: Option<PathBuf> }` with `pub fn configured(&self, name: &str) -> Option<&Path>`.
  - `pub fn configure_tools(lookup: Option<ToolLookup>)`, `pub fn current_tool_lookup() -> Option<ToolLookup>` (or `&` snapshot), and pure `pub fn find_tool_with(name: &str, lookup: Option<&ToolLookup>, path: &OsStr, pathext: Option<&OsStr>) -> Option<PathBuf>` for tests. `find_tool(name)` calls it with the global lookup and process `PATH`/`PATHEXT`.
  - `find_tool_with`: configured path if `is_executable`; else `<tools_dir>/<candidate_names>` if any executable; else PATH entries via existing `find_tool_in` logic. A configured path that does not exist or is not executable falls through.
- `SegmentDetector`: replace `tools: Option<Tools>` with a source `Auto | Fixed(Option<Tools>)`; `new`/`from_state` use `Auto`; `with_tools(Option<Tools>)` sets `Fixed`; an internal `tools(&self) -> Option<Tools>` returns `Tools::from_env().ok()` for `Auto`. Update the two call sites in `analyze` to resolve per call.
- Streaming: `SystemRunner::run` and tonemap's runner command construction use `mydia_media::find_tool(program).map(Command::new).unwrap_or_else(|| Command::new(program))` (or return the same spawn error if missing). `vainfo` and other programs still go through `Command::new(program)` when not found.

- [ ] **Step 1: Write failing tests.** `tools.rs`: configured path wins over provisioned and PATH; non-executable configured falls to provisioned; provisioned dir beats PATH; no lookup matches existing PATH test; Windows provisioned `.exe`. `segments` test: build a `SegmentDetector` before configuring tools (with temp executables), then configure `find_tool`/global lookup and verify resolution or `with_tools(None)` still forces none—prefer a pure helper test if global mutation would race; add a small serial test in `segments` or use `with_tools`.
- [ ] **Step 2: Run, expect failures** `cargo nextest run -p mydia-media` → new symbols missing.
- [ ] **Step 3: Implement** `ToolName`, `ToolLookup`, global lookup (`OnceLock<RwLock<Option<ToolLookup>>>` with poisoned-lock recovery), `find_tool_with`; update `Tools::from_env` to use `find_tool`; lazy `SegmentDetector`; streaming runners. Update `fingerprint.rs` comment, library `PARITY.toml` notes (remove `SIMPLIFIED: fpcalc is found on PATH only (no :fpcalc_path override)` and record that `tools.fpcalc_path` exists; keep status `ported` if the real fpcalc run is still untested), and `library/AGENTS.md`.
- [ ] **Step 4: Run** `cargo nextest run -p mydia-media -p mydia-library -p mydia-streaming` and `cargo clippy -p mydia-media -p mydia-library -p mydia-streaming --all-targets -- -D warnings` → PASS; `cargo run -p mydia-parity -- check` (ledger parses/wiring).
- [ ] **Step 5: Commit** `feat(media): resolved tool lookup with settings and provisioned dir`

---

### Task 3: `mydia service` and Windows service shutdown

**Files:**
- Create: `crates/server/src/service.rs` (plist rendering, launchctl commands, Windows service install/uninstall/start/stop, dispatcher entry)
- Modify: `crates/server/src/main.rs` (add `Service` subcommand, `--windows-service` hidden flag, dispatch; keep `shutdown_signal`)
- Modify: `crates/server/src/cli.rs` (`ServiceCommand` enum; `run_service_command` without DB boot)
- Modify: `crates/server/src/lib.rs` (`pub mod service;`)
- Modify: `crates/server/Cargo.toml` (`[target.'cfg(windows)'.dependencies] windows-service = "..."`)
- Test: unit tests in `service.rs`; `crates/server/tests/cli.rs`

**Interfaces:**
- `ServiceCommand { Install, Uninstall, Start, Stop }` (`clap::Subcommand`), exported from `cli`.
- `run_service_command(opts: LoadOptions, command: ServiceCommand) -> Result<(), CliFailure>` resolves the data root with `mydia_config::data_root(&opts.env)` and config file as an absolute path (the `--config` path if given, else `<CWD>/config/config.yml`). No database connection or migration.
- Pure functions:
  - `launchd_plist(label: &str, executable: &Path, data_dir: &Path, config_file: &Path) -> String`: ProgramArguments `[exe, --data-dir, root, --config, abs, serve]`; RunAtLoad true, KeepAlive true, WorkingDirectory data root, logs under `<data root>/logs/`.
  - `service_command_line(exe, data_dir, config_file) -> Vec<OsString>` on Windows (`--data-dir`, `--config`, `--windows-service`, `serve`).
  - macOS: `service_path(home: &Path) -> PathBuf` = `<home>/Library/LaunchAgents/dev.mydia.server.plist`.
- macOS commands via `std::process::Command("launchctl")`: `bootstrap gui/<uid> <plist>` (fallback `user/<uid>`), `bootout gui/<uid>/dev.mydia.server`, with error output reported. `install` writes plist + bootstraps; `start` bootstraps; `stop` boots out (idempotent); `uninstall` boots out if loaded + removes file.
- Windows: use `windows_service::service::{create_service, delete_service, start_service, control_service, ServiceStatus, ServiceStartType, ServiceControl}` (check crate API version). `install` creates/starts, `start` starts, `stop` sends Stop and waits, `uninstall` stops + deletes. `--windows-service` path uses `define_windows_service!`/`service_dispatcher::start`; callback runs `tokio::runtime::Runtime` and calls `mydia_server::run(opts, shutdown_rx)` where shutdown is a `tokio::sync::oneshot`/`watch` triggered on `ServiceControl::Stop`/`Shutdown`. Reports `StartPending`, `Running`, `StopPending`, `Stopped`.
- On Linux/other: `run_service_command` prints `Service management is supported on macOS and Windows only` to stderr and returns `CliFailure::Reported`. `service::*` platform implementation gated with `#[cfg(target_os = "macos")]`, `#[cfg(windows)]`, and a `#[cfg(not(any(target_os = "macos", windows)))]` fallback.

- [ ] **Step 1: Write failing tests.** `service.rs`: plist contains label, escaped paths, `--data-dir`, absolute config, `serve`, KeepAlive/RunAtLoad, log paths; service path; Windows command line (cfg windows) contains quoted exe, flags and hidden service flag. `cli.rs`: `mydia service install` on Linux exits non-zero with the unsupported message; `--data-dir` accepted globally; clap parses `service install|uninstall|start|stop`.
- [ ] **Step 2: Run** `cargo nextest run -p mydia-server service` → FAIL (missing).
- [ ] **Step 3: Implement** platform service module, CLI enum/dispatch, `--windows-service` handling before the tokio runtime, Windows target dependency. Add `// SIMPLIFIED(service): ...` only if any required piece is stubbed (avoid stubbing: implement fully). Ensure XML escaping for plist values.
- [ ] **Step 4: Run** `cargo nextest run -p mydia-server cli service` and `cargo clippy -p mydia-server --all-targets -- -D warnings` → PASS on Linux; on macOS/Windows the pure unit tests compile; Windows CI proves service code compiles (do not run real install in tests).
- [ ] **Step 5: Commit** `feat(server): add mydia service install/start/stop/uninstall`

---

### Task 4: Provisioner, settings, admin API, server wiring

**Files:**
- Modify: `crates/kernel/net/Cargo.toml` (`reqwest` + `stream`; `tokio` with `fs`, `io-util`), `crates/kernel/net/src/client.rs` (`download_to_file`), tests in `crates/kernel/net/tests/`
- Add workspace dep `tar = "0.4"` in `/Cargo.toml`
- Modify: `crates/features/system/Cargo.toml` (mydia-media, tar, zip with `deflate-flate2`, flate2, tokio io-util if needed)
- Create: `crates/features/system/src/tools/mod.rs`, `manifest.rs`, `archive.rs`, `provisioner.rs`
- Modify: `crates/features/system/src/lib.rs` (register service, start/after_start hooks), `settings.rs` (four `tools.*` defs), `api.rs` (routes, schemas, OpenAPI), `crates/features/settings/src/api.rs` (`display_category` "Tools"), `crates/features/settings/src/config_api.rs` (`determine_category` tools if needed)
- Modify: `crates/server/src/lib.rs` (apply tool lookup at boot, subscribe to `mydia_settings::ConfigReloaded` and refresh), `crates/server/src/features.rs` (expected settings table rows + count)
- Modify: `crates/server/tests/system_api.rs` or add `crates/features/system/tests/tools.rs` (and add to `tests/main.rs`)
- Modify: `crates/features/system/PARITY.toml` notes only if needed (no Elixir surface added)

**Interfaces:**
- `mydia_net::Client::download_to_file(&self, url: &str, dest: &Path, timeout: Duration) -> Result<u64, NetError>`: `GET url` with the client's proxy rules, reject non-2xx with `NetError::Status`, stream chunks to `dest` (create/truncate), return bytes written; map I/O or request errors to `NetError::Io` or `NetError::Request`. Add `NetError::Io(String)` if not mapping through `Request`; test with a local axum route (200 body written, 404 returns Status).
- `crates/features/system/src/tools/manifest.rs`:
  - `pub enum ArchiveKind { Zip, TarGz }`
  - `pub struct PinnedArtifact { pub tools: &'static [ToolName], pub version: &'static str, pub url: &'static str, pub sha256: &'static str, pub kind: ArchiveKind }`
  - `pub fn artifacts_for_current_platform() -> &'static [PinnedArtifact]` selected by `#[cfg(all(target_os = "macos", target_arch = "aarch64"))]`, `#[cfg(all(windows, target_arch = "x86_64"))]`, `#[cfg(all(target_os = "linux", target_arch = "x86_64"))]`, `#[cfg(all(target_os = "linux", target_arch = "aarch64"))]`; empty otherwise. The table matches section 4.2 of the spec exactly (URLs, hashes, tool lists, versions). One Windows artifact lists both `Ffmpeg` and `Ffprobe`.
- `crates/features/system/src/tools/archive.rs`:
  - `pub fn verify_sha256(path: &Path, expected_hex: &str) -> Result<(), ToolError>`; 
  - `pub fn extract_tools(path: &Path, kind: ArchiveKind, wanted: &[ToolName], dest_dir: &Path) -> Result<Vec<ToolName>, ToolError>`: find entries whose `file_name` equals the expected binary basename, write through temp file in `dest_dir` and rename, chmod 0755 on Unix; ignore any other entries and any path components; handle zip and tar.gz. Return which requested tools were found; missing expected tool is an error.
- `crates/features/system/src/tools/provisioner.rs`:
  - `pub struct ToolsProvisioner` (registered in `Services`): `config: ConfigHandle`, `data_dir: PathBuf`, `manifest: Arc<[PinnedArtifact]>` (test constructor uses a custom manifest), in-memory state map, `AtomicBool` running.
  - `pub fn lookup_from_config(config: &Config) -> ToolLookup` (tool path settings converted via `mydia_core::paths::to_native`; `tools_dir = config.data_root().join("tools")`).
  - `pub fn apply_lookup(config: &Config)` calls `mydia_media::configure_tools(Some(lookup_from_config(config)))`.
  - `pub fn status(&self) -> ToolsStatus` (schema in api.rs or tools.rs): auto_provision from config; per tool resolves with `find_tool_with` against the current lookup (and PATH); state/source/error/version/path; tools_dir stored with `to_stored`.
  - `pub fn start_boot(self: &Arc<Self>)`: if auto provision and missing tools with artifacts, spawn run unless running.
  - `pub fn retry(self: &Arc<Self>) -> ToolsStatus`: spawn run for missing/failed tools (even if auto off) unless running; return current status.
  - `pub fn on_config_reload(self: &Arc<Self>, config: &Config)`: apply lookup, refresh, and start a run if auto enabled and missing.
  - Run: set downloading, fetch each needed artifact with `Client::new(&config)` 15-minute timeout to `<tools dir>/.download-<name>.<ext>`; verify SHA-256; extract; cleanup temp files; record failures per tool. Manifest artifact with two tools marks both.
- Settings consts in `system/src/settings.rs`:
  - `TOOLS_AUTO_PROVISION` (`"tools.auto_provision"`, category `"tools"`, label `"Download media tools automatically"`, Bool, env `MYDIA_TOOLS_AUTO_PROVISION`, default `"true"`, `direct_lookup()`? read via `typed`, no need), `TOOLS_FFMPEG_PATH` (`"tools.ffmpeg_path"`, `"FFmpeg path"`, String, env `FFMPEG_PATH`), `TOOLS_FFPROBE_PATH` (`"tools.ffprobe_path"`, `"FFprobe path"`, env `FFPROBE_PATH`), `TOOLS_FPCALC_PATH` (`"tools.fpcalc_path"`, `"Fpcalc path"`, env `FPCALC_PATH`).
  - Add to `defs()`; add to `registers_every_phase_1_setting` expected table (bool default true / string none, category `"tools"`).
- API:
  - `GET /api/v1/system/tools` (`system_get_tools`, admin) → `ToolsStatus`; `POST /api/v1/system/tools/retry` (`system_retry_tools`, admin) → `ToolsStatus` (starts run). Add routes, `Doc` paths/components.
- Server wiring:
  - `run_with` after state construction: `mydia_system::tools::apply_lookup(&state.config.current())`; spawn a task (cancelled on shutdown) subscribing to `mydia_settings::ConfigReloaded` that calls `mydia_system::tools::apply_lookup(&state.config.current())` and the provisioner's `on_config_reload`. `SystemFeature::provide` inserts `ToolsProvisioner`; the server binary calls `mydia_system::tools::boot_provision(&server.services)` after `run` (and the Windows service path does the same), not `Feature::after_start`, so library tests that call `run` never hit the network.
- [ ] **Step 1: Write failing tests** in `mydia-net` (download helper), `archive.rs` (generate zip/tar.gz fixtures in test with matching basename and a `../evil` entry; extract only wanted; chmod; sha mismatch), `manifest.rs` (pinned entries well-formed, platform selection), `provisioner.rs` (local axum server serving fixture archives; boot run refuses to run with auto off; retry; failed hash status; provisioned path resolved by `find_tool_with`; two-tool archive). Settings/API tests: updated `registers_every_phase_1_setting`; system API test for admin-only `/tools` and `/retry` using system router/harness.
- [ ] **Step 2: Run** `cargo nextest run -p mydia-net -p mydia-system` → FAIL.
- [ ] **Step 3: Implement** download helper, manifest table, archive verify/extract, provisioner, settings, API, server wiring, settings category mapping. Add `tar = "0.4"` workspace dep and zip/flate2 deps. Keep download archive size streaming; use temp file names and clean them on failure.
- [ ] **Step 4: Run** `cargo nextest run -p mydia-net -p mydia-system -p mydia-settings -p mydia-server` and clippy on those crates → PASS; `cargo run -p mydia-parity -- check` (settings wiring: all new consts read).
- [ ] **Step 5: Commit** `feat(system): provision media tools from pinned builds with admin status`

---

### Task 5: Admin SPA: Tools settings and Media tools status

**Files:**
- Regenerate: `web/src/api/schema.d.ts` (`pnpm -C web gen:api`)
- Modify: `web/src/features/settings/SettingsPage.tsx` (add Tools to `PAGE_KEYS`, icon map, optional descriptions)
- Modify: `web/src/features/settings/` tests (e.g. `SettingsPage.test.tsx`) and `web/src/features/system/StatusPage.tsx` + `StatusPage.test.tsx`
- Modify: `web/src/features/system/StatusPage.tsx`: add a Media tools `AdminSection` with a tool list (state/source badges, path, error) and a Retry button (mutation POST `"/api/v1/system/tools/retry"`, invalidates `["system", "tools"]`).
- Add `toolsQuery` (`GET "/api/v1/system/tools"`, `refetchInterval: REFRESH_MS`, invalidated on retry).
- Test: `pnpm -C web lint`, `pnpm -C web test`, `pnpm -C web build`

**Interfaces:**
- Consumes `components["schemas"]["ToolsStatus"]` and `ToolStatus` from generated schema; `api.GET("/api/v1/system/tools")`, `api.POST("/api/v1/system/tools/retry")`.
- `PAGE_KEYS.Tools = ["tools.auto_provision", "tools.ffmpeg_path", "tools.ffprobe_path", "tools.fpcalc_path"]`; `CATEGORY_ICONS.Tools = "wrench"` (verify `Hero` supports it; use an existing icon name from `web/src/features/system/admin/Hero.tsx` if not).

- [ ] **Step 1:** Run `pnpm -C web gen:api` after Task 4's OpenAPI changes; confirm `ToolsStatus`/`ToolStatus` types exist.
- [ ] **Step 2:** Add the settings section and status Media tools section with Retry; update test stubs (`stubApi`) for settings general + system tools responses.
- [ ] **Step 3:** Run `pnpm -C web lint`, `pnpm -C web test`, `pnpm -C web build` → PASS; `gen:api` diff clean.
- [ ] **Step 4: Commit** `feat(web): show media tools status and retry in admin`

---

### Task 6: Docs, ledger cleanups and full verification

**Files:**
- Modify: `README.md` (native data root, `mydia service`, automatic tools provisioning, provisioning override/PATH, Linux unchanged)
- Modify: `AGENTS.md` (data root/tools notes in the relevant sections; media tool lookup order)
- Modify: `crates/features/library/PARITY.toml`, `crates/features/library/AGENTS.md`, and any `SIMPLIFIED` marker for fpcalc PATH-only (Task 2 does these; verify no stale ones remain)
- Test: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo nextest run --workspace` (with `MYDIA_REQUIRE_FFMPEG=1` if available), `pnpm -C web lint`, `pnpm -C web test`, `pnpm -C web build`, `cargo run -p mydia-parity -- check`
- Optional: `cargo check --workspace --all-targets --exclude mydia-relay --target x86_64-pc-windows-gnu` if the target is installed; otherwise CI `native` proves Windows compilation.

- [ ] **Step 1:** Update README/AGENTS docs; remove stale `SIMPLIFIED` notes this work closes (`rg 'fpcalc.*PATH|fpcalc.*simplif' crates`).
- [ ] **Step 2:** Run the full checks above and fix every failure.
- [ ] **Step 3:** `git status --short` and commit docs/ledger changes `docs: native runtime and tool provisioning` (if separate).
- [ ] **Step 4:** Merge the branch into `main` (fast-forward) per the work-next workflow, then update NEXT-94 with a comment (not closing: Part 3 and the manual check remain).

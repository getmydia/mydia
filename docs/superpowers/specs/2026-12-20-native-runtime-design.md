# Native macOS and Windows support, part 2: native runtime

- **Date:** 2026-12-20
- **Status:** design approved in conversation; awaiting written-spec review
- **Predecessor:** `docs/superpowers/specs/2026-12-19-native-portability-design.md` (part 1, portability)

## 1. Goal

The server runs natively on macOS, Windows and Linux without Docker: it keeps all runtime state under one per-OS data root, registers itself as the OS service (`mydia service`), and provisions its media tools (`ffmpeg`, `ffprobe`, `fpcalc`) at boot from pinned upstream builds with checksums compiled into the binary. Linux container behaviour is unchanged.

**Success criteria**

1. With no `MYDIA_DATA_DIR`, the default data root is `~/Library/Application Support/mydia` on macOS, `%ProgramData%\mydia` on Windows and `priv/data` on Linux. `MYDIA_DATA_DIR` (or `--data-dir`) overrides it everywhere. Certificates, the p2p keypair, the relay cache, provisioned tools, boot backups and (on macOS/Windows) the default SQLite database derive from it.
2. `mydia service install|uninstall|start|stop` registers, removes, starts and stops the current binary as a launchd user agent on macOS and as a Windows service (`mydia`). Stopping the service shuts the server down gracefully (launchd sends `SIGTERM`; the Windows service control handler signals the server's shutdown future). On other platforms the subcommand explains that it is only supported on macOS and Windows.
3. At boot, when auto-provision is on (default) and a tool is missing, the server downloads the pinned build in the background, verifies its SHA-256 before extracting, and atomically places the executable in `<data root>/tools/`. Failure never fails boot; status shows it.
4. Tool lookup order is: explicit setting (`tools.ffmpeg_path`, `tools.ffprobe_path`, `tools.fpcalc_path`), provisioned copy in `<data root>/tools/`, then `PATH` (with `PATHEXT` on Windows). Every production ffmpeg/ffprobe/fpcalc lookup goes through this order.
5. An admin endpoint and the SPA's `/admin/status` page show each tool's state, source and path, and offer Retry. The settings page has a Tools section with the auto-provision toggle and path overrides; `tools.auto_provision=false` disables automatic downloads (manual Retry still works).
6. Linux CI, Linux defaults (`mydia_dev.db`, `priv/data`, `/data/downloads`, `/config/rqbit`, `/config/gluetun`) and `parity check` are unchanged. macOS and Windows CI jobs stay green.

## 2. Data root

**Rule.** One function chooses the data root from the environment map, before any database exists:

- `MYDIA_DATA_DIR`, when non-empty (existing override; unchanged semantics), otherwise:
- macOS: `$HOME/Library/Application Support/mydia`,
- Windows: `%ProgramData%\mydia`,
- Linux: `priv/data` (the Elixir value; Docker images keep it).

When the platform variable (`HOME` / `ProgramData`) is missing, fall back to `priv/data` so an empty test environment is deterministic. Windows environment lookups are case-insensitive (`MYDIA_DATA_DIR`, `MYDIA_DATA_DIR` in any case; `ProgramData`).

`mydia_config::data_root(env)` and `Config::data_root(&self)` expose this; it lives in `crates/kernel/config/src/data_root.rs`. `remote_access::certificates::data_dir` and `HostSettings::from_config` call it instead of their duplicate `MYDIA_DATA_DIR`/`priv/data` logic.

**Derived defaults.**

- Certificates: `<data root>/mydia-self-signed.pem` and `mydia-self-signed-key.pem` (unchanged names).
- P2P identity: `P2P_KEYPAIR_PATH`, else `<data root>/p2p_keypair.bin` (unchanged override).
- Relay list cache: next to the keypair (`HostSettings::data_dir`), so `<data root>` by default.
- Provisioned tools: `<data root>/tools/`.
- SQLite default on macOS and Windows: `<data root>/mydia_dev.db` when neither `DATABASE_URL`, `DATABASE_TYPE=postgres` nor `DATABASE_PATH` is set and `database.path` is the default (`mydia_dev.db`). On Linux the default stays the relative `mydia_dev.db`, matching Elixir and the dev shell. The database banner/status show the resolved location as today.
- Config file: no change; `LoadOptions` still defaults to `config/config.yml` relative to the process CWD. `mydia service install` passes an absolute `--config` path resolved at install time, so the service does not depend on its working directory.

**CLI.** A global `--data-dir <PATH>` option sets `MYDIA_DATA_DIR` in the loaded environment for every subcommand. The service launches the binary with `--data-dir <resolved root>` so a user's shell override, or the OS default, is preserved by the service (Windows services do not inherit the shell environment).

**Compatibility.** Linux paths and Elixir compatibility are untouched. On macOS/Windows, a pre-existing install that set `MYDIA_DATA_DIR` or `DATABASE_PATH` keeps its files; an install relying on CWD moves to the per-OS default once.

## 3. Service management

New `mydia service` subcommand (`crates/server/src/cli.rs`), run without booting the database or holding the directory lock:

- `mydia service install` — register and start the service:
  - **macOS:** write `~/Library/LaunchAgents/dev.mydia.server.plist` (label `dev.mydia.server`) with `ProgramArguments` = `[<current exe>, --data-dir <root>, --config <abs config>, serve]`, `WorkingDirectory` = `<data root>`, `RunAtLoad`, `KeepAlive`, `ThrottleInterval` 10, stdout/stderr redirected to `<data root>/logs/mydia.out.log` and `.err.log` (directory created). Then `launchctl bootstrap gui/<uid> <plist>` (fall back to `user/<uid>` if `gui` is unavailable).
  - **Windows:** create an automatic service named `mydia` (display "Mydia", description mentioning mydia) through the Service Control Manager (`windows-service` crate), with binary path `"<exe>" --data-dir "<root>" --config "<cfg>" --windows-service serve`; then start it. Requires Administrator; a permission failure prints a short "run as administrator" error.
- `mydia service start` — `launchctl bootstrap` on macOS (loading the installed plist; no-op if already loaded), `StartService` on Windows.
- `mydia service stop` — `launchctl bootout` on macOS (unloads; launchd's `KeepAlive` cannot restart it), `ControlService(Stop)` and wait until stopped on Windows.
- `mydia service uninstall` — stop if running and remove the plist / delete the service.
- Linux/other: print that service management is supported on macOS and Windows only and exit non-zero.

The macOS commands shell out to `launchctl` (status checked; failures print its stderr). Plist rendering and the Windows service command line are pure functions, unit-tested on every platform.

**Windows service entry.** A hidden `--windows-service` flag (global) makes `main` call `windows_service::service_dispatcher::start("mydia", ...)` before the tokio runtime. The dispatcher callback builds a tokio runtime, runs the same serve path with a shutdown future driven by `ServiceControl::Stop` (and `Shutdown`), and reports `ServiceStatus` (`StartPending`, `Running`, `StopPending`, `Stopped`). This is the only new `unsafe`-adjacent dependency; the macro's generated code is allowed with a reasoned `#[allow(unsafe_code)]` on that module if the crate requires it. macOS uses the existing `SIGTERM` signal handler; no new shutdown code is needed there.

## 4. Tools: lookup and provisioner

### 4.1 Lookup order

`mydia_media` owns tool identity and resolution:

- `ToolName::{Ffmpeg, Ffprobe, Fpcalc}` with `as_str()`, plus the executable basename (`ffmpeg.exe` etc. on Windows).
- `ToolLookup { tools_dir: PathBuf, ffmpeg: Option<PathBuf>, ffprobe: Option<PathBuf>, fpcalc: Option<PathBuf> }`, built from config (`tools.*` settings + `Config::data_root`). Setting values are stored paths; convert at the boundary with `mydia_core::paths::to_native`.
- `configure_tools(Option<ToolLookup>)` sets the process-wide lookup (server wires it at boot and after `settings.config_reloaded`); tests use the pure `find_tool_with(name, lookup, path, pathext)`.
- `find_tool(name)` tries: configured path for that tool, if executable; `<tools_dir>/<basename>` (plus `PATHEXT` candidates on Windows), if executable; then the existing `PATH`/`PATHEXT` lookup. With no configured lookup it is today's PATH lookup.
- `Tools::from_env()` and `fpcalc` keep calling `find_tool`. `crates/features/streaming/src/hls/hwaccel.rs` and `tonemap.rs` stop invoking literal `"ffmpeg"` and resolve through `find_tool` too.
- `SegmentDetector` no longer captures `Tools::from_env()` at construction: it resolves tools lazily per analysis (the `with_tools` test seam still forces a fixed `Option<Tools>`), so a tool provisioned after boot starts working without a restart.

Settings (owned by the `system` slice, stored category `tools`):

| Key | Kind | Default | Env |
|---|---|---|---|
| `tools.auto_provision` | Bool | `true` | `MYDIA_TOOLS_AUTO_PROVISION` |
| `tools.ffmpeg_path` | String | none | `FFMPEG_PATH` |
| `tools.ffprobe_path` | String | none | `FFPROBE_PATH` |
| `tools.fpcalc_path` | String | none | `FPCALC_PATH` |

`tools.fpcalc_path` replaces the recorded `SIMPLIFIED` gap for Elixir's `:fpcalc_path` override.

### 4.2 Pinned builds

The manifest is compiled into `mydia-server` in `crates/features/system/src/tools/manifest.rs`; the URL and SHA-256 pair is the pin. Artifacts are downloaded from these exact URLs, never from a mutable "latest".

| Target | Tool(s) | Version | URL | SHA-256 | Format |
|---|---|---|---|---|---|
| macOS arm64 (`aarch64-apple-darwin`) | ffmpeg | 9.1 | `https://ffmpeg.martin-riedl.de/download/macos/arm64/1795207104_9.1/ffmpeg.zip` | `1f66e9a690a7f1c9e60b012379f8869c11818d1797f45b21dbb2f2564ba61ae1` | zip |
| macOS arm64 | ffprobe | 9.1 | `https://ffmpeg.martin-riedl.de/download/macos/arm64/1795207104_9.1/ffprobe.zip` | `6ef2df5f575042923a28537ab37adf936f28bf3e7b85de23a1447ed447ec1dbd` | zip |
| macOS arm64 | fpcalc | 1.6.2 | `https://github.com/acoustid/chromaprint/releases/download/v1.6.2/chromaprint-fpcalc-1.6.2-macos-arm64.tar.gz` | `f3bc56cb42d89a01237bb3f3629329e4ec75f7c1b0217acf6e9bf952ac47979b` | tar.gz |
| Windows x64 (`x86_64-pc-windows-msvc`) | ffmpeg + ffprobe | 9.0.2 | `https://www.gyan.dev/ffmpeg/builds/packages/ffmpeg-9.0.2-essentials_build.zip` | `60f467265b1e312373dbcd92200c2618a74850f98d3d078e94296bb3fa2047ba` | zip |
| Windows x64 | fpcalc | 1.6.2 | `https://github.com/acoustid/chromaprint/releases/download/v1.6.2/chromaprint-fpcalc-1.6.2-windows-x86_64.zip` | `b74369726676670af3ab0eadff45f960cf969fdf4a87a971ba37eaf8d530e874` | zip |
| Linux x86_64 (`x86_64-unknown-linux-gnu`) | ffmpeg | 9.1 | `https://ffmpeg.martin-riedl.de/download/linux/amd64/1795205506_9.1/ffmpeg.zip` | `707d4fa675932cc310e39e1506ac9224049786119689e345fed1c453a8a0896e` | zip |
| Linux x86_64 | ffprobe | 9.1 | `https://ffmpeg.martin-riedl.de/download/linux/amd64/1795205506_9.1/ffprobe.zip` | `5e4c53c9c86d6371027efa83d62c2cea00e02ded0234d8cc952d06c9259e4b33` | zip |
| Linux x86_64 | fpcalc | 1.6.2 | `https://github.com/acoustid/chromaprint/releases/download/v1.6.2/chromaprint-fpcalc-1.6.2-linux-x86_64.tar.gz` | `c968ad4a0821592a79b158fb2e1f46cbe0a22a0a1dbc0743c67d68e75d15d2bb` | tar.gz |
| Linux arm64 (`aarch64-unknown-linux-gnu`) | ffmpeg | 9.1 | `https://ffmpeg.martin-riedl.de/download/linux/arm64/1795204341_9.1/ffmpeg.zip` | `e42242dd20b01cf9fe6cff1902b6e5e72be07c2b551d95abc8f332cdb0ff7d86` | zip |
| Linux arm64 | ffprobe | 9.1 | `https://ffmpeg.martin-riedl.de/download/linux/arm64/1795204341_9.1/ffprobe.zip` | `a1561aa2136bce9f51dac9b13be4480466a3031f82907d551619dcdc3b867ccc` | zip |
| Linux arm64 | fpcalc | 1.6.2 | `https://github.com/acoustid/chromaprint/releases/download/v1.6.2/chromaprint-fpcalc-1.6.2-linux-arm64.tar.gz` | `3aa1498126ed272d805bc9d081c77965c9e1e1a0891bb112c13b56ef2ad47bad` | tar.gz |

Martin-Riedl builds are configured `--enable-gpl --enable-libx264 --enable-libx265`; gyan.dev essentials is the GPL build; Chromaprint releases are the upstream fpcalc binaries. Other targets (Intel macOS, Windows ARM, other Linux architectures) have no manifest entry and report `unsupported`; lookup still tries the setting, a provisioned copy and `PATH`.

### 4.3 Provisioner

A `ToolsProvisioner` service in the `system` slice (`crates/features/system/src/tools/`):

- **Boot:** the server binary calls `mydia_system::tools::boot_provision(&server.services)` after `run` (and the Windows service path does the same), which spawns the check without blocking boot. Library tests that call `run` never download. It resolves each tool through the configured lookup. If `tools.auto_provision` is true and a missing tool has a manifest artifact, it starts one background provisioning run.
- **Run:** downloads each needed archive to a temporary file under `<data root>/tools/` with `mydia_net::Client::new(&config.current()).download_to_file(...)` (so `proxy.other` and VPN routing apply; a new streaming helper on `mydia-net`, not the buffering `raw`). It computes SHA-256 before opening the archive; a mismatch deletes the temp file and records `failed` with a message naming the tool/reason, never a download body. It extracts only entries whose file name equals the expected executable (`ffmpeg`, `ffprobe`, `fpcalc`, plus `.exe` on Windows) — archive paths are never used as output paths — writes them to temporary siblings, sets mode `0755` on Unix (Windows inherits default ACL), and renames them into `<data root>/tools/`. A single archive may provide multiple tools (gyan.dev has ffmpeg and ffprobe). Zip and tar.gz are both handled (`zip`, `tar`, `flate2`).
- **Status:** `GET /api/v1/system/tools` (`system_get_tools`, admin) returns `{ auto_provision, tools_dir, tools: [{ name, version, source, state, path, error }] }`. `source` is `setting | provisioned | path | null`; `state` is `ready | downloading | failed | missing | unsupported`. `POST /api/v1/system/tools/retry` (`system_retry_tools`, admin) starts a run for missing/failed tools if one is not already running and returns the current status. Retry works even when auto-provision is off; auto-provision only governs boot.
- **Make ready:** as each binary lands, the configured lookup resolves it; the next `find_tool` resolves the provisioned copy.
- **Config reload:** the server subscribes to `settings.config_reloaded` (it already depends on `mydia_settings`), rebuilds `ToolLookup` from the new config, calls `mydia_media::configure_tools`, and asks the provisioner to refresh status; if auto-provision was just enabled and tools are missing it starts a run.
- **Errors:** provisioning errors are logged and shown in status; they never abort boot or HTTP requests. Features keep their existing tool-missing errors until a tool is ready.

### 4.4 Admin UI

- `/admin/status` gains a "Media tools" section (after Configuration) listing each tool with a state badge, source, path and error, plus a Retry button that POSTs the retry endpoint and refreshes the status query. The page already polls every 5 s.
- Settings gains a Tools category with the auto-provision toggle and the three path overrides. The `settings` slice's `display_category` maps `tools` to "Tools"; the SPA `PAGE_KEYS` and icon map add it.
- After the OpenAPI change, regenerate `web/src/api/schema.d.ts` with `pnpm -C web gen:api` and commit it.

## 5. Linux and Docker

No behaviour change: `priv/data`, relative `mydia_dev.db`, `/data/downloads`, `/config/rqbit`, `/config/gluetun` remain defaults. The provisioner runs on native Linux too when ffmpeg is absent; the Docker image's ffmpeg on `PATH` wins over nothing and is never downloaded. `mydia service` is unsupported on Linux (containers manage their own lifecycle).

## 6. Tests and CI

- **Data root:** pure tests for `MYDIA_DATA_DIR`, per-OS default and empty-env fallback (`#[cfg]` per platform); bootstrap database tests updated for macOS/Windows; remote_access keypair/certificate tests updated; `--data-dir` override works in CLI tests.
- **Lookup:** unit tests for explicit > provisioned > PATH, executable checks, Windows `PATHEXT`; `SegmentDetector` resolves tools after construction; streaming command runner resolves `ffmpeg` through `find_tool` (existing fake-runner tests unchanged).
- **Provisioner:** a local axum server serves tiny generated zip/tar.gz archives with matching and mismatched hashes; tests cover download + extract + chmod + atomic name, checksum mismatch failure, status transitions, retry, auto-provision off, and archive path traversal being ignored. Manifest tests assert every pinned entry parses and hashes are 64 hex chars; platform selection is `#[cfg]`-tested.
- **Service:** plist generation and Windows command-line rendering are pure unit tests; Linux/other `mydia service` prints the unsupported message and exits non-zero. No test registers a real service.
- **API/SPA:** system API tests for `GET /tools` and `POST /tools/retry` (admin-only); settings table test updated with the four new keys; SPA tests for the Settings Tools section and Status Media tools section; `pnpm -C web lint`, `test`, `build`, `gen:api` freshness.
- **CI:** existing `rust`, `native` (macOS/Windows), `web`, `release-build` and `parity` jobs stay green. New tests avoid network and run on all three OSes.

## 7. Risks

- **Stale tool lookups.** `find_tool` reads a process-wide lookup; tests set it through the pure function rather than mutating global state. Production updates it on boot and config reload only.
- **Large archive downloads.** A Windows archive is ~115 MB. The download streams to disk (never buffered in memory), uses the proxy-aware client, and is bounded by a 15-minute request timeout.
- **Windows compilation.** `windows-service` and the service dispatcher only compile on Windows; the `test-windows` CI job proves it. macOS launchctl invocations are pure command construction plus a status check.
- **Existing `FILE` paths.** The data-root consumers are the ones enumerated in section 2; `plugins.override_dir`, download paths, VPN paths and library paths keep their settings/Elixir defaults.
- **Part 3** (release pipeline, signing/notarization) is a separate spec and plan; this document only defines the runtime the release binaries run in.

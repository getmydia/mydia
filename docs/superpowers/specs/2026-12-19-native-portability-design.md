# Native macOS and Windows support, part 1: portability

- **Date:** 2026-12-19
- **Status:** design approved in conversation; awaiting written-spec review

## 1. Goal

End users run mydia natively on macOS and Windows, without Docker, from one downloaded binary. This spec covers the first of three sub-projects: the workspace builds, passes its tests and works correctly on macOS arm64 and Windows x64. Distribution and the native runtime follow in their own specs (section 2).

**Success criteria**

1. `cargo nextest run --workspace --exclude mydia-relay` and `cargo clippy --workspace --all-targets --exclude mydia-relay -- -D warnings` pass on a `macos-latest` (arm64) and a `windows-latest` (x64) CI runner, on SQLite, with `MYDIA_REQUIRE_FFMPEG=1`.
2. On Windows, a library rooted at a drive path (`D:\Media\TV`, entered with either separator) scans, imports, organizes and plays; every stored `relative_path` uses `/`.
3. A database written on Linux (or by Elixir) opens on Windows; after changing its library roots to local paths, every file resolves without migrating rows.
4. Linux behaviour, the Linux CI jobs and `parity check` are unchanged.
5. A manual run on each OS scans a local library, plays a file and transcodes one with software encoding.

**Context at the time of writing**

- The server has no release pipeline; CI builds a Linux release binary only, and the port spec plans one Docker image. Windows and macOS are mentioned nowhere.
- Many Unix-only spots already have `cfg(unix)` / `cfg(not(unix))` branches: organizer, placement, trash store, move, VPN gate and settings file, certificates, p2p keypair, the shutdown signal.
- Two unguarded uses of `std::os::unix` break compilation off Unix: `find_on_path`/`is_executable` in `crates/kernel/media/src/tools.rs` and `executable()` in `crates/features/library/src/segments/fingerprint.rs`. Neither handles `.exe`.
- Paths are built with `PathBuf::join`/`strip_prefix` (`scan/walk.rs` `absolute`/`relative`, `files.rs` `absolute_path`) and then handled as strings by roughly 107 sites in the slices that split or compare on `/`. On Windows `relative()` would yield `Show\a.mkv` and `absolute()` mixed separators.
- Linux-specific reads: `/proc/mounts` (`downloads/src/path_mapping.rs`), `/proc/sys/kernel/hostname` and `/etc/hostname` (`library/src/imports/runs.rs`).
- The `vpn` slice drives Gluetun inside the Linux container (`/config/gluetun`, `vpn-exec`, NET_ADMIN/TUN preflight). Hardware transcoding is VAAPI only.
- mydia is AGPL-3.0-or-later; the transcoder uses `libx264` and `libx265`.

## 2. The three sub-projects

| # | Sub-project | Scope | Spec |
|---|---|---|---|
| 1 | Portability | This document. | here |
| 2 | Native runtime | Per-OS default data root (`~/Library/Application Support/mydia`, `%ProgramData%\mydia`) resolved in one place; `mydia service install\|uninstall\|start\|stop` (launchd daemon, Windows service); service-stop shutdown on Windows; the ffmpeg/ffprobe/fpcalc provisioner. | to write |
| 3 | Release pipeline | Tag-triggered build of `mydia-macos-arm64` and `mydia-windows-x64.exe` (SPA embedded); macOS binary codesigned with a Developer ID and notarized (bare binary, ticket checked online); Windows unsigned, with a signing step that activates when a certificate secret exists. | to write |

Decisions already taken for 2 and 3, recorded so their specs start from them:

- **No installers.** One self-contained binary per platform; service registration is a subcommand of the binary.
- **Targets:** macOS arm64 and Windows x64. Intel macOS and Windows ARM later.
- **Signing:** Apple Developer ID available; no Windows certificate yet.
- **ffmpeg is downloaded, not bundled.** When a tool is missing, mydia downloads pinned GPL builds from upstream builders (e.g. BtbN or gyan.dev for Windows, osxexperts or evermeet for macOS, chromaprint releases for `fpcalc`), verifies a SHA-256 compiled into the binary and stores them under `<data root>/tools/`. It does so automatically in the background at boot; features needing a tool report it as not ready until then; the admin UI shows status and a retry; a setting opts out. Lookup order: explicit setting, provisioned copy, `PATH`. Native Linux binaries use the same mechanism; the Docker image keeps its own ffmpeg.

## 3. Path model

**Rule.** Every path stored in the database or passed between slices as a string uses `/` as separator, on every OS. Native separators exist only at the filesystem boundary.

| Value | macOS / Linux | Windows |
|---|---|---|
| `library_paths.path` (root) | `/Volumes/Media/TV` | `D:/Media/TV`, normalized on save (`D:\Media\TV` accepted as input) |
| `media_files.relative_path` | `Show/S01/a.mkv` | `Show/S01/a.mkv` |
| Path-mapping prefixes, local download paths | unchanged | normalized to `/` |
| Paths reported by a remote download client | verbatim | verbatim (the client's OS decides) |

**Module.** `mydia_core::paths` becomes the one crossing point:

- `to_stored(&Path) -> String`: separators to `/`; strips a Windows verbatim prefix (`\\?\`, and `\\?\UNC\` to `//`); nothing else changes. Identity on Unix.
- `to_native(&str) -> PathBuf`: the reverse, used only to call `std::fs` / `tokio::fs`. Identity on Unix.
- `relative(path, root) -> String` and `absolute(root, rel) -> String` replace `scan/walk.rs`'s helpers and back `files.rs`'s `absolute_path`. Keep their current contracts: `s3://` roots go to `maintenance::dirs`; a leading `/` on `rel` is ignored; a path outside the root is returned unchanged. On Windows, the prefix test treats `\` and `/` as equal and compares the drive letter case-insensitively.

**Work.** The string sites already assume `/`; they stay correct once every value reaching them went through `to_stored`. The work is the entry points where paths arrive: directory walks (`scan/walk.rs`, sidecars, trash, move, placement, posters), settings input (library paths, download and generated-file directories), the import browser and the local side of download clients. Each converts with `to_stored`; each filesystem call on a stored string converts with `to_native`.

**Compatibility.** Conversion is the identity on Linux and macOS, so Elixir parity and existing data hold. A Linux or Elixir database opened on Windows keeps its `/media/tv` roots until the user edits them; relative paths need no change.

**Out of scope.** Case-insensitive comparison of whole paths (drive letter only); Windows long-path handling beyond stripping `\\?\` on the way in; UNC paths are supported only as `std::path` handles them and stored as `//server/share/...`.

## 4. Tools, host facts and defaults

- **Tool lookup.** One function in `mydia_media` (`find_tool(name)`) serves ffmpeg, ffprobe and fpcalc; `fingerprint.rs` calls it instead of its own copy. Unix: each `PATH` entry, regular file with any execute bit (today's check). Windows: each `PATH` entry joined with the name plus each `PATHEXT` extension (default `.COM;.EXE;.BAT;.CMD`), first regular file wins. Sub-project 2 later puts the setting and provisioned copy ahead of `PATH` inside this function.
- **Hostname.** `imports/runs.rs` reads the machine name through one function: on Linux it keeps today's order (`/proc/sys/kernel/hostname`, then `/etc/hostname`); elsewhere it uses the `hostname` crate.
- **Mounts.** `/proc/mounts` is Linux only. Off Linux the mount list is empty and dependent features (path-mapping suggestions, storage summary) report unknown. Marked `SIMPLIFIED(<surface>)` with the ledger notes updated.
- **Defaults unchanged.** `mydia_dev.db`, `priv/data`, `/data/downloads`, `/config/rqbit`, `/config/gluetun` keep their Elixir values here; per-OS defaults are sub-project 2. Every setting holding a local path accepts a native Windows path and stores it per section 3.

## 5. Linux-only features

- **VPN.** `VpnFeature` stays registered everywhere, so routes, settings and the OpenAPI document are identical across OSes. Off Linux, `PreflightReason` gains `UnsupportedPlatform` (`unsupported_platform`), reported as the blocking reason without reading the preflight file; enabling the VPN surfaces it; `proxy.target = vpn` keeps refusing requests with `ProxyUnavailable` through the existing not-ready path.
- **Hardware transcoding.** VAAPI already depends on the device existing; off Linux the transcoder chooses software x264/x265. A test asserts the chosen encoder off Linux.
- **File modes.** Existing `cfg(unix)` mode-600/700 handling (certificates, VPN settings file, p2p keypair) becomes a no-op on Windows, which has no equivalent permission bits; each spot carries a `SIMPLIFIED` marker naming ACLs as the full answer.
- **Inode and device checks.** The `not(unix)` fallbacks in organizer, placement, trash store and move already compile; their behaviour is reviewed and covered by the Windows test run (same-volume detection, rename versus copy).
- **Shutdown.** `main.rs` already falls back to Ctrl-C off Unix; Windows service stop is sub-project 2.

## 6. CI and tests

- **Jobs.** `test-macos` (`macos-latest`; `macos-14` was retired) and `test-windows` (`windows-latest`) in `ci.yml`, on every PR and on `main`. Each installs the pinned Rust toolchain with rustup (no Node: debug builds embed the placeholder SPA) and ffmpeg (Homebrew, Chocolatey); runs clippy and nextest as in criterion 1 with `MYDIA_REQUIRE_FFMPEG=1`. No devenv (it is Linux only), no kache unless it supports the runner. Postgres, Redis, e2e and the relay stay on Linux. If runner minutes become a problem, fall back to `main` plus PRs labelled `platform`.
- **Test gating.** A test that relies on Unix semantics (modes, symlink creation, `PermissionsExt`: e.g. `library/tests/delete.rs`, `server/tests/library_api.rs`, `streaming/tests/downloads.rs`, `settings/tests/library_paths.rs`) is gated with `#[cfg(unix)]` on the test, never by deleting assertions. A Windows counterpart is added where the behaviour exists there.
- **New tests.** `mydia_core::paths` unit tests run on all three OSes (drive letters, mixed separators, verbatim prefixes, UNC, outside-root, `s3://`). `find_tool` tests with a fake `ffmpeg.exe` on a temp `PATH` and `PATHEXT`. A Windows scan/import test against a temp directory asserts `/` in stored relative paths.
- **Docs.** README gains a short "building on macOS and Windows" note (rustup, ffmpeg on `PATH`); AGENTS.md records the path rule (section 3) and the new CI jobs.

## 7. Risks

- **Hidden path sites.** A missed entry point stores a backslash path. Mitigation: the Windows scan/import/organizer tests, and a debug assertion in the repository write path that a stored relative path contains no `\`.
- **Test-suite assumptions.** Tests may hardcode `/tmp` or `/` paths. Fixing these is part of the work; they are found by running the suite on Windows.
- **Third-party crates.** wasmtime (cranelift), iroh, sqlx, rustls/ring support both targets; if one fails to build, it is pinned or feature-gated and the gap recorded here.

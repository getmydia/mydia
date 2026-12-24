# The Rust server compared with the Elixir one

The README of the repository the port was written in (`mydia-rs`), kept for its measurements.

`mydia-rs` is a Rust and TypeScript port of [Mydia Server](https://github.com/getmydia/mydia) and its metadata relay (`mydia-relay`).

It is built as a drop-in replacement for existing Elixir deployments:

- **Same database and state.** Adopts an existing Elixir SQLite or PostgreSQL database in place without re-migrating, using the same schema, `oban_jobs` queue table, `config.yml`, environment variables, and `p2p_keypair.bin`.
- **Same credentials and tokens.** Preserves bcrypt password hashes, Guardian JWTs, Argon2id API keys, encrypted TOTP secrets, recovery codes, and paired device tokens across a switch in either direction.
- **Unchanged clients and plugins.** Serves the exact Player GraphQL and Library GraphQL SDLs (enforced in CI against the tracked Elixir commit) and runs existing WebAssembly plugins on Wasmtime.
- **One binary, embedded SPA.** Embeds the React + TypeScript web UI directly in the `mydia` executable and selects SQLite or PostgreSQL at runtime from the connection string.

See the [port design spec](https://board.mydia.dev/NEXT/pages/169), [roadmap](roadmap.md), and generated [parity report](parity.md) for current surface coverage against the tracked Elixir baseline.

---

## Comparison with the Elixir version

All measurements below compare **production release builds** of both servers on the same host (`12th Gen Intel Core i5-12500H`, 12 cores / 16 threads, 32 GiB RAM, Linux `x86_64`) against tracked commit `870a9ecb0`:

- **Elixir:** `MIX_ENV=prod mix release` (Elixir 1.20, Erlang/OTP 29, `RELEASE_DISTRIBUTION=none`, prebuilt Rustler NIFs).
- **Rust:** `cargo build --release` (`lto = "thin"`, `codegen-units = 1`, `strip = true`) with the production `web/dist` bundle embedded.

### Architecture & packaging at a glance

| Area | Elixir (`mydia`) | Rust (`mydia-rs`) |
|---|---|---|
| **Runtime** | Erlang BEAM VM (`erts`) + 3 separate Rustler `.so` NIFs (`mydia_p2p`, `mydia_subsync`, `wasmex`) | Single native binary sharing one `tokio` runtime, allocator, and `rustls`/`ring` stack |
| **Database selection** | **Compile-time** (`DATABASE_TYPE=sqlite\|postgres` produces 2 separate releases and 2 Docker images per arch) | **Runtime** (one binary and one Docker image serves both `sqlite://` and `postgres://`) |
| **Web UI** | Phoenix LiveView (server-rendered HTML + stateful WebSocket process per open browser tab) | Embedded React + TypeScript SPA (`rust-embed`) + stateless `/api/v1` REST & Server-Sent Events |
| **Background jobs** | Oban on `oban_jobs` | `mydia-jobs` in-house engine on the same `oban_jobs` table (uniqueness, retries, cron) |
| **Metadata relay** | Alpine + ERTS + BEAM release | Static `musl` binary on `gcr.io/distroless/static-debian12` ([`Dockerfile.relay`](../../Dockerfile.relay)) |

### Memory usage

Measured via `/proc/<pid>/smaps_rollup` (RSS and PSS) on identical copies of a SQLite WAL database with **500 movies, 100 TV shows, 2,014 episodes, and 2,505 media files** (`pool_size = 5`), and via `docker stats` for the relay containers:

| Workload | Elixir | Rust (`mydia-rs`) | Reduction |
|---|---:|---:|---:|
| **`mydia` server — Idle after boot** | 640 MiB RSS (553 MiB PSS) | **83 MiB RSS** (81 MiB PSS) | **7.7× less RAM** |
| **`mydia` server — Active single client (`c = 1`)** | 637 MiB RSS (549 MiB PSS) | **153 MiB RSS** (151 MiB PSS) | **4.2× less RAM** |
| **`mydia` server — Sustained 32-client load (`c = 32`)** | 751 MiB RSS (664 MiB PSS) | **239 MiB RSS** (237 MiB PSS) | **3.1× less RAM** |
| **`mydia-relay` — Idle container working set** | 58.4 MiB | **1.8 MiB** | **32× less RAM** |

Notes on memory behaviour:

- **SQLite page cache dominates active RSS.** Both servers pin SQLite to WAL mode with up to a 64 MiB page cache per pooled connection (`PRAGMA cache_size = -64000`, `pool_size = 5`). Under heavy multi-connection table scans, most of `mydia-rs`'s post-load growth (`83 MiB → 239 MiB`) is SQLite's in-process page cache rather than Rust heap allocations.
- **Zero per-tab UI state.** In Elixir, each open browser tab maintains a stateful LiveView process on the server holding assigns and DOM diff state. In `mydia-rs`, the UI runs in the browser and subscribes to a shared `tokio::sync::broadcast` SSE bus.

### Binary & Docker image size

In Elixir, each Rustler NIF (`mydia_p2p.so`, `wasmex`, `mydia_subsync.so`) links its own copy of the Rust standard library and dependencies alongside ERTS and `.beam` bytecode, and the Ecto adapter is fixed at compile time. `mydia-rs` links `iroh`, `wasmtime`, SeaORM (SQLite + PostgreSQL), bundled `libsqlite3`, and the 4.0 MB SPA bundle once with thin LTO:

| Artifact (`linux/amd64`) | Elixir | Rust (`mydia-rs`) | Difference |
|---|---:|---:|---|
| **Server app payload (uncompressed)** | ~239 MB BEAM release (+ 45 MB optional Flutter `/player` = ~284 MB) **× 2 DB builds** | **109.1 MB** (`104 MiB`) single stripped binary (includes SPA + SQLite + Postgres) | **2.2× smaller** (and covers both DBs) |
| **Server app payload (compressed / layer)** | 99.3 MB compressed release layer (with `/player`) | **42.9 MB** (`40.9 MiB`) gzipped binary | **2.3× smaller** |
| **Server Docker image (compressed pull)** | 304.1 MB (`:latest`) + 304 MB (`:latest-pg`) — **2 images per arch** | **~45 MB** minimal distroless image, or **~245 MB** full image — **1 image per arch** | **6.8× smaller** minimal image; halves published image matrix |
| **`mydia-relay` app payload** | 46.4 MB BEAM release | **14.2 MB** static `musl` binary (7.4 MB gzip) | **3.3× smaller** |
| **`mydia-relay` Docker image** | 64.2 MB uncompressed (25.7 MB compressed pull on Alpine) | **16.3 MB** uncompressed (~7.6 MB compressed pull on `distroless/static`) | **3.9× smaller** |

> **Why the full server Docker image is ~245–304 MB:** In [`ghcr.io/getmydia/mydia`](https://github.com/getmydia/mydia/pkgs/container/mydia), ~200 MB of the 304.1 MB compressed pull is non-application runtime tooling (`180.0 MB` for `ffmpeg` plus Intel/Mesa VA-API & Vulkan `llvm` GPU transcoding drivers, and `20.1 MB` for `rqbit` + `gluetun`). Because the `mydia` Rust binary links only `libc`/`libm`/`libgcc_s` (or statically links `musl`), deployments that do not need bundled VPN/torrent binaries or Mesa GPU drivers can run a ~45 MB distroless server image, while the full batteries-included image still drops ERTS and ships **one** tag for both SQLite and PostgreSQL.

### Startup & request performance

Benchmarked sequentially against the same **500-movie, 100-show, 2,014-episode, 2,505-file** SQLite WAL database (`pool_size = 5`, `LOG_LEVEL=warning`, Bearer JWT auth, HTTP keep-alive, 1 s warmup + measured run). Response payload byte counts matched identically between Elixir and Rust on every endpoint:

| Benchmark | Elixir (`mix release`) | Rust (`mydia --release`) | Result |
|---|---:|---:|---|
| **Cold startup to HTTP 200 `/health`** (warm FS cache / cold first boot) | 1.60–2.84 s (4.56 s cold) | **44–85 ms** (383 ms cold) | **~33× faster boot** |
| **Player GraphQL: `MoviesFiltered(first: 50)`** (`19.5 KB` JSON) — interactive `p50` (`c = 1`) | 31.3 ms | **9.8 ms** | **3.2× lower latency** |
| **Player GraphQL: `MoviesFiltered(first: 50)`** — concurrent throughput (`c = 32`) | 19.6 req/s (`1,603 ms` p50) | **119.4 req/s** (`256 ms` p50) | **6.1× higher throughput** |
| **Player GraphQL: `TvShowsFiltered(first: 50)`** (`29.5 KB` JSON, watch status + next episode) — interactive `p50` (`c = 1`) | 84.2 ms (11.3 req/s) | **27.1 ms** (**35.0 req/s**) | **3.1× lower latency** |
| **Player GraphQL: `TvShowsFiltered(first: 50)`** — concurrent throughput (`c = 32`) | 12.4 req/s (`2,773 ms` p99) | **22.2 req/s** (`1,472 ms` p99) | **1.8× higher throughput** |
| **REST: `GET /api/v1/media/:show_id`** (`11.9 KB` JSON, show + 48 episodes) — interactive `p50` (`c = 1`) | 1.30 ms (713 req/s) | **0.87 ms** (**1,038 req/s**) | **1.5× faster** |
| **REST: `GET /api/v1/media/:show_id`** — concurrent throughput (`c = 32`) | 732 req/s (`105.7 ms` p99) | **1,458 req/s** (**`23.9 ms` p99**) | **2.0× throughput · 4.4× lower p99** |
| **Player GraphQL: `TvShowDetail`** (`1.1 KB` JSON, 4 seasons / 48 episodes) — interactive `p50` (`c = 1`) | 18.0 ms (51.8 req/s) | **15.8 ms** (**60.5 req/s**) | **1.15× faster** (`c = 1`); Elixir reaches 188 vs. 117 req/s at `c = 32` |

---

## Repository layout

```text
crates/
  kernel/      core, db, jobs, events, http, graphql, config, media, net
  features/    18 vertical feature slices (accounts, library, streaming, indexers, downloads, plugins, ...)
  shared/      shared Rust crates (mydia_p2p_core, mydia_media_names, mydia_subsync, mydia_plugin_sdk, ...)
  server/      the `mydia` binary: registers features, embeds the SPA, CLI
  relay/       `mydia-relay`, the metadata relay binary
web/           React + TypeScript SPA (mirrors crates/features)
parity/        Elixir surface inventory, differential replay harness, parity report generator
docs/          roadmap, parity report, architecture decisions, relay cutover and release runbook
```

## Development & building

The reproducible Linux development environment (Rust toolchain, `cargo-nextest`, `mold`, Node 24, `pnpm`, `ffmpeg`, per-worktree PostgreSQL 17, and Chromium for Playwright) is defined with [devenv](https://devenv.sh) in [`devenv.nix`](devenv.nix):

```bash
# Enter the dev shell (or use `direnv allow`)
devenv shell

# Start this worktree's Postgres, `mydia serve` and the Vite dev server
devenv up

# Build the SPA and release server binary
pnpm -C web build
cargo build --release -p mydia-server

# Run the server (uses SQLite by default, or PostgreSQL when DATABASE_URL / DATABASE_TYPE=postgres is set)
./target/release/mydia serve

# Build the metadata relay Docker image
docker build -f Dockerfile.relay -t mydia-relay:local .
```

### Building on macOS and Windows

The server also builds and runs natively on macOS (arm64) and Windows (x64). devenv is Linux only, so install the tools directly:

- Rust through [rustup](https://rustup.rs) (it reads `rust-toolchain.toml`), Node 24 and `pnpm` for the SPA.
- Optional `ffmpeg` and `ffprobe` on `PATH` (`brew install ffmpeg` on macOS, `choco install ffmpeg` on Windows). When they or `fpcalc` are missing, the server downloads pinned builds into `<data root>/tools/` automatically at boot (verify checksums first). Set `tools.auto_provision=false` (or `MYDIA_TOOLS_AUTO_PROVISION=false`) to opt out; `/admin/status` shows each tool and offers Retry.

```bash
pnpm -C web install && pnpm -C web build
cargo run --release -p mydia-server -- serve
```

**Data root and service.** Without `MYDIA_DATA_DIR` (or `--data-dir <PATH>`), runtime state lives in `~/Library/Application Support/mydia` on macOS, `%ProgramData%\mydia` on Windows and `priv/data` on Linux. The self-signed HTTPS certificates, `p2p_keypair.bin`, relay cache, provisioned tools and (on macOS/Windows) the default SQLite database are there. Register the current binary as an OS service (launchd user agent on macOS, the `mydia` Windows service; run elevated on Windows):

```bash
mydia service install     # install and start
mydia service start|stop  # start or stop the installed service
mydia service uninstall   # stop and remove it
```

Service management is macOS/Windows only; Linux containers manage their own lifecycle. `tools.ffmpeg_path`, `tools.ffprobe_path` and `tools.fpcalc_path` override the provisioned copy and `PATH` (lookup order: setting, `<data root>/tools/`, `PATH`). Linux and Docker defaults are unchanged.

The built-in VPN needs the Linux container image and reports `unsupported_platform` elsewhere. Hardware transcoding (VAAPI) is Linux only; other systems transcode in software. Without an `openssl` binary the server makes its self-signed HTTPS certificate itself.

### Native release binaries

Every GitHub Release carries the server as `mydia-server-linux-x64`, `mydia-server-linux-arm64`, `mydia-server-macos-arm64` and `mydia-server-windows-x64.exe`, with their checksums in `SHA256SUMS`. The binaries are bare executables with the SPA embedded; there is no installer or archive. `relay-v*` tags are for the separate metadata relay image, not the server. See [`docs/release.md`](docs/release.md) for the operator runbook.

Download the asset for your platform, make it executable on macOS, and check the version:

```bash
chmod +x mydia-server-macos-arm64
./mydia-server-macos-arm64 --version
```

```powershell
.\mydia-server-windows-x64.exe --version
```

Then create a `config/config.yml` with `server.guardian_secret_key` (at least 32 characters) and `server.secret_key_base` (the server refuses to start without the guardian secret, and the service does not inherit your shell environment), then run `mydia service install` from the directory where the binary lives (`./mydia-server-macos-arm64 service install` for the launchd user agent; `.\mydia-server-windows-x64.exe service install` from an elevated PowerShell for the Windows service). The service registers that binary's path and the absolute config path, so keep both there or uninstall and reinstall after moving them. See [`docs/release.md`](docs/release.md) for the config snippet.

The macOS binary is Developer ID-signed, hardened-runtime and notarized. It is a bare binary (no installer and no notarization staple), so the first launch of a quarantined download needs network access for Gatekeeper to fetch the notary ticket. The Windows binary is unsigned until a code-signing certificate secret is configured, so a SmartScreen warning is expected. `ffmpeg`, `ffprobe` and `fpcalc` are not bundled: they still auto-provision at runtime under `<data root>/tools/` (see above).

### Checks

```bash
cargo nextest run --workspace                      # Rust test suite (SQLite, plus Postgres under `devenv up`)
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
pnpm -C web test                                   # SPA Vitest unit & component tests
pnpm -C web e2e                                    # Playwright end-to-end tests
```

## License

AGPL-3.0-or-later.

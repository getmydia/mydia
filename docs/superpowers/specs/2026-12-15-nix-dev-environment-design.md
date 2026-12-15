# Nix dev environment, worktree friendly, with Nix-based CI

- **Date:** 2026-12-15
- **Status:** implemented; see section 11 for changes made during implementation

## 1. Goal

Many git worktrees of mydia-rs (Claude Code agents under `.claude/worktrees/`, plus the main checkout) build, test, serve and run e2e at the same time, each in a ready environment, without colliding on ports, Postgres or `target/` locks, and without a cold full build per worktree. CI runs the same toolchain through Nix.

**Success criteria**

1. A new agent worktree, on its first command, has the pinned toolchain on PATH, a running Postgres of its own, and `MYDIA_TEST_POSTGRES_URL` set, with no manual step.
2. Two worktrees run `cargo nextest run --workspace` (with Postgres) and `mydia serve` concurrently without interfering.
3. On btrfs, a new worktree's first `cargo build` reuses the main checkout's build output (reflink seed) instead of building from scratch.
4. Every CI job runs inside `nix develop`; CI's Postgres and Chromium come from the same mechanisms as local ones.
5. `rust-toolchain.toml` remains the only file naming the Rust version; contributors using plain rustup keep working.

**Context at the time of writing**

- No Nix files exist. Rust 1.97.0 from `rust-toolchain.toml` via rustup; CI uses Node 24 and pnpm 12.
- The DB test harness (`crates/kernel/db/src/harness.rs`) creates a `mydia_test_<uuid>` database per test on the server at `MYDIA_TEST_POSTGRES_URL`; nextest limits DB tests to 8 at a time.
- e2e already picks a free port and a temp SQLite DB; `MYDIA_E2E_CHROMIUM` exists because Playwright's downloaded Chromium does not run on NixOS.
- `web/vite.config.ts` proxies `/api` to a hardcoded `localhost:4000`.
- `target/` reaches ~67–70 GB per checkout; the host filesystem is btrfs.
- `../mydia` uses devenv with path-hashed per-worktree ports. This design uses a plain flake instead (section 3).

## 2. Decisions

| Topic | Decision |
|---|---|
| Nix layer | Plain `flake.nix` devShell plus small scripts; no devenv, no process manager |
| Postgres | One server per worktree, data in the worktree, Unix socket only, started on shell entry |
| Build reuse | Reflink-copy `target/debug` (minus `incremental/`) from the main checkout into a new worktree |
| Build size | `[profile.dev] debug = "line-tables-only"`, dependencies `debug = false` |
| Agents | Claude Code `SessionStart` hook loads the dev shell; `nix develop -c` documented as fallback |
| CI | Every job runs in `nix develop`; Postgres via the same script, Chromium from nixpkgs |

## 3. Why a plain flake, not devenv

Agents mostly run one-shot commands (`cargo nextest`, `pnpm test`) and never `devenv up`. devenv's Postgres is a supervised long-running process, which fits that poorly (`../mydia` already polls around it). A flake needs only Nix in CI, which `nix develop -c` uses directly, and evaluates faster. The stateful parts devenv would provide (Postgres, ports) are each a short script here.

## 4. Files

```
flake.nix                 entry point: inputs, devShells.default, checks
flake.lock
nix/shell.nix             the devShell definition
.envrc                    use flake; watch_file rust-toolchain.toml web/package.json nix/shell.nix
scripts/dev-env           sourced by shellHook: per-worktree vars, dev-pg ensure, seeding
scripts/dev-pg            ensure | start | stop | status | gc | psql | serve-env
scripts/worktree-seed     reflink-seed target/ from the main checkout
scripts/agent-env         SessionStart hook body for Claude Code
scripts/test-dev-env.sh   end-to-end test of the above (section 8)
.claude/settings.json     SessionStart hook registration
```

`.gitignore` gains `/.dev` and `/.direnv`.

## 5. The shell

Inputs: `nixpkgs` (nixos-unstable), `rust-overlay` (follows nixpkgs), `flake-utils`.

- **Rust:** `rust-bin.fromRustupToolchainFile ./rust-toolchain.toml`. No Rust version appears in any Nix file.
- **Rust tooling:** `cargo-nextest`, `mold` (linker, via `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS` or `.cargo/config.toml` scoped to the shell; decided in the plan), `pkg-config`, and any native libraries the workspace needs (audited in the plan).
- **Web:** `nodejs_24`, `pnpm` (major 12, matching CI today).
- **Database:** `postgresql_17` (CI's current major).
- **Browser:** `playwright-driver.browsers`; the shell exports `PLAYWRIGHT_BROWSERS_PATH` to it and `PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS=1`. `@playwright/test` in `web/package.json` is pinned exactly (no caret) to `playwright-driver.version`. The shellHook compares the version in `web/pnpm-lock.yaml` with `playwright-driver.version` and prints an error naming both when they differ. `MYDIA_E2E_CHROMIUM` stays as an override.
- **Cargo profile** (workspace `Cargo.toml`, applies to everyone, Nix or not):

  ```toml
  [profile.dev]
  debug = "line-tables-only"

  [profile.dev.package."*"]
  debug = false
  ```

  Full debug info on demand: `CARGO_PROFILE_DEV_DEBUG=true`.

## 6. Per-worktree state (`scripts/dev-env`)

Sourced by the shellHook; idempotent; silent on success; well under a second when the worktree is already set up.

**Identity.** `WT_ROOT=$(git rev-parse --show-toplevel)`, `WT_ID` = first 8 hex chars of sha256 of `WT_ROOT`. State lives in `$WT_ROOT/.dev/`.

**Ports.** `base = 20000 + (WT_ID mod 400) * 10`.

| Variable | Value | Used by |
|---|---|---|
| `PORT` | `base` | `mydia serve` (existing config key) |
| `VITE_PORT` | `base + 1` | `vite` dev server |

`web/vite.config.ts` reads `VITE_PORT` for its server port and proxies `/api` to `http://127.0.0.1:${PORT}`, defaulting to 5173 and 4000 when unset. e2e keeps choosing a free port. `.dev/env.local`, if present, is sourced last and may override anything. Two worktrees can hash to the same slot (400 slots); `.dev/env.local` is the fix, and `dev-env` warns when `PORT` is already bound at shell entry.

**Postgres (`scripts/dev-pg`).**

- Data directory `$WT_ROOT/.dev/pg/data`, `initdb --auth=trust -U postgres` on first start.
- Socket directory `${XDG_RUNTIME_DIR:-/tmp}/mydia-pg/$WT_ID`. It cannot live in the worktree: a path such as `…/.claude/worktrees/bridge-cse_…/.dev/pg/.s.PGSQL.5432` exceeds the 107-byte Unix socket limit. `listen_addresses=''` disables TCP. The server writes `$sockdir/root` containing `WT_ROOT`.
- The shell exports `MYDIA_TEST_POSTGRES_URL=postgres://postgres@/postgres?host=$sockdir`. `DATABASE_URL` is not set by default, so `mydia serve` uses SQLite; `dev-pg serve-env` prints the exports to point `mydia serve` at Postgres (for use in `.dev/env.local` or by hand).
- `dev-pg ensure` (called by `dev-env`): runs `gc`, then starts the server if it is not running. Warm start ~1 s, first `initdb` ~3 s. A start failure prints the log path and leaves the shell usable (SQLite-only tests still run; with `MYDIA_REQUIRE_POSTGRES=1` they fail, as intended).
- `dev-pg gc`: for every socket directory under `mydia-pg/`, stops the server if the worktree in its `root` file no longer exists (`pg_ctl stop -D` cannot be used once the data dir is gone, so `gc` signals the postmaster PID recorded alongside `root`) and removes the directory.
- Default `max_connections` (100) suffices for one worktree's 8 concurrent DB tests.

**`target/` seeding (`scripts/worktree-seed`).** Run by `dev-env` only when `$WT_ROOT/target` does not exist and `WT_ROOT` is not the main checkout (`$(git rev-parse --git-common-dir)/..`).

- Skips if the main checkout has no `target/debug`.
- Skips if the main checkout's `target/debug/.cargo-lock` is held (`flock -n` fails): a build is running there.
- Copies `target/debug` with `cp -a --reflink=always`, excluding `incremental/`, into a temporary directory, then renames it to `target/debug`. If the filesystem cannot reflink, removes the partial copy and skips; the worktree does a normal build.
- Prints one line saying it seeded or why it skipped.

## 7. Agents and CI

**Claude Code.** `.claude/settings.json` registers a `SessionStart` hook running `scripts/agent-env`, which evaluates the dev shell (`nix print-dev-env`), writes its exported variables into the session environment Claude Code provides to hooks, and runs `dev-env`. The exact hook contract is taken from current Claude Code documentation during planning. Fallback, documented in `AGENTS.md`: prefix commands with `nix develop -c`.

**CI (`.github/workflows/ci.yml`).** For every job:

- Replace `rustup toolchain install`, `pnpm/action-setup`, `actions/setup-node` and `playwright install --with-deps` with `DeterminateSystems/nix-installer-action` and a Nix store cache action (lean: `nix-community/cache-nix-action`; the choice is confirmed in planning against current availability).
- Run steps as `nix develop -c …` (via a job-level `defaults.run.shell` so steps stay one-liners).
- Keep `Swatinem/rust-cache` for `target/`; cache the pnpm store with `actions/cache` keyed on `web/pnpm-lock.yaml`.
- `rust` job: drop the `services: postgres` container; the shellHook starts Postgres. Keep `MYDIA_REQUIRE_POSTGRES=1`.
- New `dev-env` job: `nix flake check` and `scripts/test-dev-env.sh`.

## 8. Verification

`scripts/test-dev-env.sh`, run locally (btrfs) and in CI (ext4):

1. Creates a throwaway repo clone with two worktrees in a temp dir.
2. Enters the shell in each; asserts distinct `PORT`, a socket path under 107 bytes, and `psql` reachable through `MYDIA_TEST_POSTGRES_URL` in both.
3. Asserts seeding happened (reflink filesystem) or was skipped with its message (otherwise).
4. Removes one worktree, runs `dev-pg gc` from the other, asserts the removed worktree's server is gone and the other's still answers.
5. Asserts the Playwright version guard passes.

Plus, as acceptance: the full existing CI (fmt, clippy, nextest with Postgres, web tests, build, e2e, parity) passes under Nix.

## 9. Docs

- `AGENTS.md`: a "Dev environment" section (`direnv allow` or `nix develop`; `dev-pg`; port scheme and `.dev/env.local`; `CARGO_PROFILE_DEV_DEBUG=true`); replace the `MYDIA_E2E_CHROMIUM` NixOS note.
- Port design spec, testing section: "locally, through testcontainers" becomes "locally, through the per-worktree Postgres in the Nix dev shell".

## 10. Out of scope

Nix packaging of the `mydia` binary, container images, git hooks, automated `flake.lock` updates, a CI check that no other file names a Rust version, sccache.

## 11. Amendments during implementation

- **Postgres also listens on TCP.** It listens on `127.0.0.1:$MYDIA_PG_PORT` (`PORT + 2`), and `MYDIA_TEST_POSTGRES_URL` uses it. sqlx rejects socket URLs that have an empty host. Tests also rebuild Elixir-style `DATABASE_HOST`/`DATABASE_PORT` settings from the URL. The socket remains, for `dev-pg` and psql.
- **No fsync.** The server starts with `initdb --no-sync` and runs with `fsync=off`. On btrfs, initdb took about 8 s with fsync and about 0.3 s without, and the data is disposable.
- **Inherited file descriptors are closed.** `dev-pg` closes every fd above 2 before starting Postgres. Determinate Nix passes a lock fd down to the shellHook. When a long-lived server held it, Nix's crash reporter stayed alive, and so did the caller's pipe.
- **A stale server is restarted.** When the server is up but listening on another port or socket, `dev-pg` restarts it with the current settings.
- **Ports and `env.local` live in `scripts/lib/worktree.sh`.** That makes `dev-pg`, which runs as its own process, see the same overrides.
- **`agent-env` writes only what the shell changed.** It exports only the variables the dev shell adds or changes, and prints one summary line, which Claude Code adds to the session's context.
- **CI setup is a local composite action** (`.github/actions/nix-shell`). This branch was verified locally only: actionlint, plus every job's commands run in the dev shell. The repository has no remote yet, so the first GitHub Actions run is still pending.
- **Changes from the final review:**
  - TCP logins need a password, generated into `.dev/pg/password` (mode 600). Socket logins stay trust.
  - `MYDIA_TEST_POSTGRES_URL` is exported only when this worktree's own server is up, so a port collision can never point tests at another worktree's server.
  - A stale `postmaster.pid` is acted on only when its PID is this data directory's postmaster.
  - The flake declares Linux systems only.
  - The env file `agent-env` writes re-derives the per-worktree state when a command runs in a different worktree from the one the session started in.

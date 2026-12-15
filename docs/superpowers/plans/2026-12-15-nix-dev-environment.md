# Nix Dev Environment Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A flake dev shell in which every git worktree gets the pinned toolchain, its own socket-only Postgres, its own ports and a reflink-seeded `target/`, used by Claude Code agents through a SessionStart hook and by every CI job.

**Architecture:** `flake.nix` defines one devShell whose `shellHook` sources `scripts/dev-env`. Per-worktree logic lives in small bash scripts sharing `scripts/lib/worktree.sh` (identity and paths). `scripts/test-dev-env.sh` tests the scripts against throwaway git repos; it runs inside the shell (`nix develop -c`).

**Tech Stack:** Nix flakes (nixos-unstable, oxalica/rust-overlay, flake-utils), bash, PostgreSQL 17, GitHub Actions (DeterminateSystems/nix-installer-action, nix-community/cache-nix-action).

**Spec:** `docs/superpowers/specs/2026-12-15-nix-dev-environment-design.md`

## Global Constraints

- Rust version is named only in `rust-toolchain.toml` (`1.97.0`); Nix reads it with `rust-bin.fromRustupToolchainFile ./rust-toolchain.toml`.
- Package set: `nixpkgs` = `github:NixOS/nixpkgs/nixos-unstable`; `rust-overlay` follows `nixpkgs`.
- Shell packages: `postgresql_17`, `nodejs_24`, `pnpm` (12.x; nixos-unstable has 12.9.0 at time of writing), `cargo-nextest`, `mold`, `playwright-driver.browsers`, `iproute2` (for `ss`), `util-linux` (for `flock`). The workspace's only native build need is a C compiler (`cc`, `ring`, bundled `libsqlite3-sys`), which `mkShell`'s stdenv provides; no openssl.
- `@playwright/test` is pinned exactly to nixpkgs' `playwright-driver.version`: **1.64.1** at time of writing (the lockfile has 1.66.0, so this is a downgrade). Re-check with `nix eval --raw .#…` after locking (Task 1).
- Ports: `base = 20000 + (0x$WT_ID % 400) * 10`; `PORT = base`; `VITE_PORT = base + 1`. `WT_ID` = first 8 hex chars of `sha256(WT_ROOT)`.
- State dir `$WT_ROOT/.dev/`. Postgres data `$WT_ROOT/.dev/pg/data`, log `$WT_ROOT/.dev/pg/log`. Socket dir `${XDG_RUNTIME_DIR:-/tmp}/mydia-pg/$WT_ID` containing files `root` (WT_ROOT) and `pid` (postmaster PID). `listen_addresses=''`, trust auth, superuser `postgres`.
- `MYDIA_TEST_POSTGRES_URL=postgres://postgres@/postgres?host=<socket dir>`. `DATABASE_URL` is never set by default.
- `scripts/dev-env` is **sourced** into interactive shells: no `set -e`, no `exit`; every failure prints one line to stderr and returns.
- Sockets: assert the full socket path `<socket dir>/.s.PGSQL.5432` is under 107 bytes.
- New files must be `git add`ed before `nix develop` sees them (flakes only see tracked files).
- `.gitignore` gains `/.dev` and `/.direnv`.

## Review Focus

1. **Worktree path containing spaces** → every script quotes paths; shell entry, Postgres and seeding work. Test `test_path_with_spaces` (Task 3).
2. **Stale Postgres after crash or reboot** (socket dir under `/run/user` wiped, `postmaster.pid` left in the data dir, process dead) → `dev-pg ensure` starts a fresh server. Test `test_pg_recovers_after_kill` (Task 3).
3. **PID reuse in `gc`** (recorded PID now belongs to an unrelated process) → `gc` never signals a process whose `/proc/<pid>/comm` is not `postgres`/`postmaster`; it still removes the stale socket dir. Test `test_gc_ignores_reused_pid` (Task 3).
4. **Concurrent shell entry in one worktree** (direnv and the agent hook at once) → `ensure` serialises on `flock $WT_ROOT/.dev/pg/lock`; both callers succeed against one server. Test `test_pg_concurrent_ensure` (Task 3).
5. **Shell entered outside a git checkout** (e.g. `nix develop github:…` or a tarball) → tools load; `dev-env` prints one line and skips per-worktree setup. Test `test_outside_git` (Task 2).

---

### Task 1: Flake, shell and cargo profile

**Files:**
- Create: `flake.nix`, `flake.lock` (generated), `nix/shell.nix`, `.envrc`
- Modify: `Cargo.toml` (append profiles), `.gitignore`, `web/package.json`, `web/pnpm-lock.yaml`

**Interfaces:**
- Produces: `devShells.<system>.default`; env vars `PLAYWRIGHT_BROWSERS_PATH`, `PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS=1`, `MYDIA_NIX_PLAYWRIGHT_VERSION` (= `playwright-driver.version`). `shellHook` = `source "$(git rev-parse --show-toplevel 2>/dev/null || pwd)/scripts/dev-env" 2>/dev/null || true` — guarded so the shell works before Task 2 lands (Task 2 replaces it with the final hook, see Task 2 Step 3).

- [ ] **Step 1: Write `nix/shell.nix`** as a function `{ pkgs, rustToolchain }: pkgs.mkShell { … }` with the Global Constraints package list plus `rustToolchain`. Linker: on Linux set `CARGO_TARGET_<HOST_TRIPLE_UPPER>_RUSTFLAGS = "-C link-arg=-fuse-ld=mold"` computed from `pkgs.stdenv.hostPlatform.rust.rustcTarget`; no `.cargo/config.toml`.
- [ ] **Step 2: Write `flake.nix`** with the three inputs, `flake-utils.lib.eachDefaultSystem`, `rustToolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml`, `devShells.default = import ./nix/shell.nix { … }`, and `checks.devShell = self.devShells.${system}.default`.
- [ ] **Step 3: Write `.envrc`**: `watch_file rust-toolchain.toml nix/shell.nix web/package.json` then `use flake`. Add `/.dev` and `/.direnv` to `.gitignore`.
- [ ] **Step 4: Append to `Cargo.toml`**

```toml
[profile.dev]
debug = "line-tables-only"

[profile.dev.package."*"]
debug = false
```

- [ ] **Step 5: Lock and verify versions**

Run: `git add -A && nix flake lock && nix develop -c bash -c 'rustc --version; cargo nextest --version; node --version; pnpm --version; postgres --version; echo $MYDIA_NIX_PLAYWRIGHT_VERSION'`
Expected: `rustc 1.97.0`, node `v24.*`, pnpm `12.*`, postgres `17.*`, and the Playwright version. If that version is not 1.64.1, use the printed one in Step 6.

- [ ] **Step 6: Pin Playwright.** In `web/package.json` set `"@playwright/test": "<exact version from Step 5>"` (no caret), then `nix develop -c pnpm -C web install`.
- [ ] **Step 7: Verify the toolchain builds, links with mold and runs e2e on the Nix Chromium**

Run: `nix develop -c bash -c 'cargo build -p mydia-server && readelf -p .comment target/debug/mydia | grep -q mold && pnpm -C web build && pnpm -C web e2e'`
Expected: exit 0; e2e `1 passed`.

- [ ] **Step 8: Verify `nix flake check`** passes, then commit

```bash
git add flake.nix flake.lock nix/shell.nix .envrc Cargo.toml .gitignore web/package.json web/pnpm-lock.yaml
git commit -m "build: Nix flake dev shell; dev profile keeps line tables only"
```

---

### Task 2: `dev-env`: identity, ports, Vite, Playwright guard

**Files:**
- Create: `scripts/lib/worktree.sh`, `scripts/dev-env`, `scripts/test-dev-env.sh`
- Modify: `nix/shell.nix` (shellHook), `web/vite.config.ts`

**Interfaces:**
- Produces `scripts/lib/worktree.sh` (sourced, no side effects beyond variables), function `wt_identity` → returns 1 if not in a git checkout; else sets and exports `WT_ROOT`, `WT_ID`, `MYDIA_DEV_STATE` (`$WT_ROOT/.dev`), `MYDIA_PG_SOCKET_DIR`, `WT_MAIN_ROOT` (`$(cd "$(git rev-parse --git-common-dir)/.." && pwd)`), `WT_IS_MAIN` (`1`/`0`). Also `MYDIA_SCRIPTS` = absolute dir of `scripts/` resolved from `BASH_SOURCE`.
- Produces `scripts/dev-env` (sourced): calls `wt_identity`; exports `PORT`, `VITE_PORT`, `MYDIA_TEST_POSTGRES_URL`; sources `$MYDIA_DEV_STATE/env.local` last if present; runs the Playwright guard; later tasks add `dev-pg ensure` (Task 3) and `worktree-seed` (Task 4) calls. Honours `MYDIA_DEV_NO_PG=1` and `MYDIA_DEV_NO_SEED=1` (skip those calls; used by tests).
- Produces `scripts/test-dev-env.sh [case…]`: runs every `test_*` function (or the named ones) in a fresh `mktemp -d` under `$MYDIA_TEST_TMP` (default: `$repo/.dev/test-tmp`, so it shares the repo's filesystem), with `XDG_RUNTIME_DIR` pointed into that temp dir; helpers `fail msg`, `assert_eq got want msg`, `make_repo dir` (git init + one commit), `make_worktree repo dir`. Prints `ok <case>` / `FAIL <case>: msg`; exits nonzero on any failure.

- [ ] **Step 1: Write the failing tests** in `scripts/test-dev-env.sh`

```bash
test_ports_follow_formula() {   # in a worktree named "wt-a"
  ( cd "$wt" && MYDIA_DEV_NO_PG=1 MYDIA_DEV_NO_SEED=1 source "$SCRIPTS/dev-env"
    assert_eq "$PORT" "$((20000 + (0x$WT_ID % 400) * 10))" PORT
    assert_eq "$VITE_PORT" "$((PORT + 1))" VITE_PORT
    assert_eq "$WT_ID" "$(printf %s "$WT_ROOT" | sha256sum | cut -c1-8)" WT_ID )
}
test_env_local_overrides()      # .dev/env.local with `export PORT=31337` → PORT=31337
test_main_vs_worktree()         # WT_IS_MAIN=1 in the main repo, 0 in a `git worktree add` child; WT_MAIN_ROOT equal in both
test_test_url_uses_socket()     # MYDIA_TEST_POSTGRES_URL == "postgres://postgres@/postgres?host=$MYDIA_PG_SOCKET_DIR"; ${#MYDIA_PG_SOCKET_DIR}+15 < 107
test_outside_git()              # sourcing from a non-git temp dir returns 0, prints one line containing "not a git checkout", leaves PORT unset
test_playwright_guard()         # MYDIA_NIX_PLAYWRIGHT_VERSION=0.0.1 → stderr contains "0.0.1" and the lockfile's version; matching version → no output
```

- [ ] **Step 2: Run and see them fail**

Run: `nix develop -c scripts/test-dev-env.sh`
Expected: FAIL (missing `scripts/dev-env`).

- [ ] **Step 3: Implement `scripts/lib/worktree.sh` and `scripts/dev-env`; set the shellHook** to `source "$(git rev-parse --show-toplevel 2>/dev/null)/scripts/dev-env"` guarded by `[ -f … ]`. The guard reads the version from `web/pnpm-lock.yaml`'s `'@playwright/test@X':` key. Port warning: if `ss -Hltn "sport = :$PORT"` prints anything, warn once: `mydia: port $PORT is in use; if not by this worktree, set PORT in .dev/env.local`.
- [ ] **Step 4: Vite.** In `web/vite.config.ts` set `server.port` to `Number(process.env.VITE_PORT ?? 5173)` and the `/api` proxy to `` `http://127.0.0.1:${process.env.PORT ?? 4000}` ``.
- [ ] **Step 5: Run the tests**

Run: `nix develop -c scripts/test-dev-env.sh && nix develop -c pnpm -C web build`
Expected: six `ok` lines; build succeeds.

- [ ] **Step 6: Commit**

```bash
git add scripts/lib/worktree.sh scripts/dev-env scripts/test-dev-env.sh nix/shell.nix web/vite.config.ts
git commit -m "build(dev): per-worktree identity, ports and Playwright guard"
```

---

### Task 3: `dev-pg`: per-worktree Postgres

**Files:**
- Create: `scripts/dev-pg`
- Modify: `scripts/dev-env` (call `"$MYDIA_SCRIPTS/dev-pg" ensure` unless `MYDIA_DEV_NO_PG=1`), `scripts/test-dev-env.sh`

**Interfaces:**
- Consumes: `wt_identity` (Task 2).
- Produces: `scripts/dev-pg <cmd>` with `ensure` (gc, then start if not running; exit 0 when the server answers `pg_isready`), `start`, `stop`, `status` (exit 0 running, 3 stopped), `gc`, `psql [args…]` (exec psql against this worktree), `serve-env` (prints `export DATABASE_URL=postgres://postgres@/mydia_dev?host=<sockdir>` and creates `mydia_dev` if missing). `ensure`/`start`/`stop` hold `flock "$MYDIA_DEV_STATE/pg/lock"`.

- [ ] **Step 1: Write the failing tests**

```bash
test_pg_ensure_and_reach()      # ensure → `psql "$MYDIA_TEST_POSTGRES_URL" -Atc 'select 1'` == 1; socket dir has files `root` (== WT_ROOT) and `pid`; no TCP listener on 5432 from this server (`ss -Hltn` lists no line whose process is this pid)
test_pg_two_worktrees()         # ensure in wt-a and wt-b → both reachable, different socket dirs; `create database x` in a does not appear in b
test_gc_reaps_removed_worktree() # ensure in wt-a and wt-b; `git worktree remove --force wt-b`; `dev-pg gc` from wt-a → wt-b's pid is gone, its socket dir removed, wt-a still answers
test_gc_ignores_reused_pid()    # fake socket dir: root=/nonexistent, pid=<pid of `sleep 60 &`> → gc removes the dir; `kill -0` on sleep still succeeds
test_pg_recovers_after_kill()   # ensure; kill -9 the postmaster; rm -rf the socket dir; ensure → reachable again
test_pg_concurrent_ensure()     # fresh worktree: `dev-pg ensure & dev-pg ensure & wait` → both exit 0; one server (one `pid` file, reachable)
test_path_with_spaces()         # worktree dir "wt with space": dev-env + ensure succeed, reachable
```

Each test stops the servers it started (`dev-pg stop` in a `trap … RETURN`).

- [ ] **Step 2: Run and see them fail**

Run: `nix develop -c scripts/test-dev-env.sh test_pg_ensure_and_reach`
Expected: FAIL (`dev-pg` missing).

- [ ] **Step 3: Implement `scripts/dev-pg`** (`set -euo pipefail`; it is executed, not sourced). Start: `initdb -D data --auth=trust -U postgres --no-instructions` when `data/PG_VERSION` is missing; `pg_ctl -D data -l log -w -o "-c listen_addresses='' -k <sockdir>" start`; then write `root` and `pid` (first line of `data/postmaster.pid`). `gc` signals only when `/proc/$pid/comm` is `postgres` or `postmaster`, sends TERM, waits up to 10 s, then removes the socket dir. On start failure print `mydia: postgres failed to start, see <log>` and exit 1; `dev-env` reports it and continues.
- [ ] **Step 4: Run all tests**

Run: `nix develop -c scripts/test-dev-env.sh`
Expected: all `ok`.

- [ ] **Step 5: Real workspace check.** In this worktree: `nix develop -c bash -c 'MYDIA_REQUIRE_POSTGRES=1 cargo nextest run --workspace'`
Expected: all tests pass, Postgres variants included.

- [ ] **Step 6: Commit**

```bash
git add scripts/dev-pg scripts/dev-env scripts/test-dev-env.sh
git commit -m "build(dev): per-worktree Postgres on a Unix socket, started on shell entry"
```

---

### Task 4: `worktree-seed`

**Files:**
- Create: `scripts/worktree-seed`
- Modify: `scripts/dev-env` (call it when `WT_IS_MAIN=0`, `$WT_ROOT/target` absent, and `MYDIA_DEV_NO_SEED` unset), `scripts/test-dev-env.sh`

**Interfaces:**
- Consumes: `wt_identity` (`WT_ROOT`, `WT_MAIN_ROOT`, `WT_IS_MAIN`).
- Produces: `scripts/worktree-seed` (executed); prints exactly one line starting `mydia: seeded target/debug from` or `mydia: not seeding target/: <reason>`; exit 0 in both cases. Reasons: `main checkout has no target/debug`, `a build is running in the main checkout`, `filesystem cannot reflink`, `target/ already exists`, `this is the main checkout`.

- [ ] **Step 1: Write the failing tests.** In the main repo create `target/debug/deps/a.rlib` and `target/debug/incremental/x/y`.

```bash
test_seed_copies_or_explains()  # probe: `cp --reflink=always` of a small file in $MYDIA_TEST_TMP works?
                                #  yes → new worktree has target/debug/deps/a.rlib, no target/debug/incremental, message "seeded"
                                #  no  → no target/ in worktree, message contains "filesystem cannot reflink"
test_seed_skips_during_build()  # `flock main/target/debug/.cargo-lock sleep 5 &` → message contains "a build is running"; no target/ created
test_seed_never_in_main()       # run in main repo → "this is the main checkout"
test_seed_leaves_no_partial()   # reflink fs only: make main/target/debug/deps/b unreadable (chmod 000) → seed fails cleanly: no target/ and no `.dev/seed-*` temp dir left
```

- [ ] **Step 2: Run and see them fail**

Run: `nix develop -c scripts/test-dev-env.sh test_seed_copies_or_explains`
Expected: FAIL.

- [ ] **Step 3: Implement `scripts/worktree-seed`**: check the lock with `flock -n` on `.cargo-lock` (cargo takes `flock(2)` there); copy into `$WT_ROOT/.dev/seed-$$/debug` with `cp -a --reflink=always`, skipping `incremental` (copy top-level entries of `target/debug` except `incremental`); on success `mkdir -p target && mv .dev/seed-$$/debug target/debug`; on any failure `rm -rf` the temp dir and print the reason.
- [ ] **Step 4: Run all tests**, then the real check: create a fresh worktree of this repo on btrfs after a `cargo build` in the main checkout, enter its shell, and run `cargo build -p mydia-server`.

Run: `nix develop -c scripts/test-dev-env.sh`
Expected: all `ok`; the real fresh-worktree build finishes in well under the cold build time (record both durations in the commit message body).

- [ ] **Step 5: Commit**

```bash
git add scripts/worktree-seed scripts/dev-env scripts/test-dev-env.sh
git commit -m "build(dev): seed a new worktree's target/ by reflink from the main checkout"
```

---

### Task 5: Claude Code SessionStart hook

**Files:**
- Create: `scripts/agent-env`, `.claude/settings.json`
- Modify: `scripts/test-dev-env.sh`

**Interfaces:**
- Produces: `scripts/agent-env` (executed by the hook). Contract (Claude Code docs: SessionStart hooks receive `CLAUDE_ENV_FILE`; lines written there are sourced before every Bash tool command): if `nix` is missing or `CLAUDE_ENV_FILE` unset, print one line to stderr and exit 0. Otherwise run `bash -c 'eval "$(nix print-dev-env "$1")" >&2; export -p' _ "$CLAUDE_PROJECT_DIR"` and append the result to `$CLAUDE_ENV_FILE`, dropping these variables: `PWD OLDPWD SHLVL _ TMP TMPDIR TEMP TEMPDIR NIX_BUILD_TOP HOME TERM`. (`print-dev-env` ends with `eval "${shellHook:-}"`, so `dev-env` — and with it `dev-pg ensure` and seeding — runs once, at session start.) Verify the hook contract against current Claude Code documentation before writing; adjust only the I/O, not the behaviour.
- `.claude/settings.json`: `{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"\"$CLAUDE_PROJECT_DIR\"/scripts/agent-env","timeout":600}]}]}}`

- [ ] **Step 1: Write the failing test**

```bash
test_agent_env()   # CLAUDE_ENV_FILE=$tmp/env CLAUDE_PROJECT_DIR=$REPO scripts/agent-env → exit 0; file has a PATH= line and MYDIA_TEST_POSTGRES_URL; no TMPDIR/NIX_BUILD_TOP/PWD lines;
                   # `env -i HOME=$HOME bash -c "source $tmp/env; rustc --version; psql \"\$MYDIA_TEST_POSTGRES_URL\" -Atc 'select 1'"` prints rustc 1.97.0 and 1
test_agent_env_without_nix()  # PATH without nix → exit 0, one stderr line, env file untouched
```

- [ ] **Step 2: Run and see them fail**

Run: `nix develop -c scripts/test-dev-env.sh test_agent_env test_agent_env_without_nix`
Expected: FAIL.

- [ ] **Step 3: Implement `scripts/agent-env` and `.claude/settings.json`.**
- [ ] **Step 4: Run the tests**, then the real check: start a new Claude Code session in a fresh worktree and have it run `rustc --version && echo $PORT && cargo nextest run -p mydia-db`.
Expected: tests `ok`; the session shows rustc 1.97.0, a port in 20000–23990 and passing tests including Postgres.

- [ ] **Step 5: Commit**

```bash
git add scripts/agent-env .claude/settings.json scripts/test-dev-env.sh
git commit -m "build(dev): load the dev shell into Claude Code sessions"
```

---

### Task 6: CI on Nix

**Files:**
- Modify: `.github/workflows/ci.yml`

**Interfaces:**
- Consumes: the devShell (Task 1), `dev-env`'s `dev-pg ensure` (Task 3), `scripts/test-dev-env.sh`.

- [ ] **Step 1: Rewrite every job's setup.** Replace `rustup toolchain install`, `pnpm/action-setup`, `actions/setup-node` and `playwright install --with-deps` with `DeterminateSystems/nix-installer-action@main` and `nix-community/cache-nix-action` (use the major its README currently names; `primary-key: nix-${{ runner.os }}-${{ hashFiles('flake.lock', 'nix/**', 'rust-toolchain.toml') }}`). Set job-level `defaults.run.shell: nix develop -c bash -eo pipefail {0}`. Keep `Swatinem/rust-cache@v2`. Add `actions/cache` for `~/.local/share/pnpm/store` keyed on `hashFiles('web/pnpm-lock.yaml')`.
- [ ] **Step 2: `rust` job.** Remove `services: postgres` and the `MYDIA_TEST_POSTGRES_URL` env entry (the shell sets it); keep `MYDIA_REQUIRE_POSTGRES: "1"`. Steps unchanged otherwise.
- [ ] **Step 3: `web` job.** Drop `defaults.run.working-directory: web` and use `pnpm -C web …` in each step (so `nix develop` runs from the flake root); delete the `playwright install` step; the stale-schema check becomes `git diff --exit-code web/src/api/schema.d.ts`; artifact path stays `web/dist`.
- [ ] **Step 4: Add job `dev-env`** (no `needs`): `nix flake check`, then `scripts/test-dev-env.sh` (on the runner's ext4 the seed test takes its "cannot reflink" branch).
- [ ] **Step 5: Commit**

```bash
git add .github/workflows/ci.yml
git commit -m "ci: run every job in the Nix dev shell"
```

- [ ] **Step 6: Verify.** Push the branch and watch the run; fix forward with new commits.

Run: `git push -u origin HEAD && gh run watch --exit-status`
Expected: every job green: rust (nextest reports the Postgres variants ran), web (e2e `1 passed`), release-build, parity, parity-inventory, dev-env.

---

### Task 7: Docs

**Files:**
- Modify: `AGENTS.md`, `docs/superpowers/specs/2026-12-14-mydia-rs-port-design.md:293`

- [ ] **Step 1: `AGENTS.md`**: add a "Dev environment" section after "Tests" covering `direnv allow` (or `nix develop`), what each worktree gets (`PORT`/`VITE_PORT` formula, socket Postgres, `MYDIA_TEST_POSTGRES_URL`), `scripts/dev-pg` commands including `serve-env`, `.dev/env.local`, target seeding, `CARGO_PROFILE_DEV_DEBUG=true` for full debug info, `nix develop -c` as the fallback for agents without the hook, and `scripts/test-dev-env.sh`. In the SPA section replace the `MYDIA_E2E_CHROMIUM` NixOS sentence with: "The dev shell provides Chromium; `@playwright/test` is pinned to nixpkgs' Playwright, so bump both together. `MYDIA_E2E_CHROMIUM` still overrides the browser."
- [ ] **Step 2: Port design spec line 293**: "locally, through testcontainers" → "locally, through the per-worktree Postgres in the Nix dev shell".
- [ ] **Step 3: Commit**

```bash
git add AGENTS.md docs/superpowers/specs/2026-12-14-mydia-rs-port-design.md
git commit -m "docs: document the Nix dev environment"
```

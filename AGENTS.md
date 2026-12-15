# AGENTS.md

mydia-rs is a Rust port of the Elixir [mydia](../mydia) media server: one binary (`mydia`), a SeaORM data layer that runs on SQLite or Postgres against the same schema Elixir uses, a REST/OpenAPI API for a TypeScript SPA, and a player GraphQL API. See the [design spec](docs/superpowers/specs/2026-12-14-mydia-rs-port-design.md) for goals, decisions and phases.

## Directory map

```
crates/
  kernel/      core, db, jobs, events, http, config, net (shared infrastructure)
  features/    one crate per feature slice
  shared/      crates copied from mydia/native
  server/      the binary: registers features, embeds the SPA, CLI
web/           TypeScript SPA (src/features/<feature> mirrors crates/features)
parity/        inventory generator, reports
docs/          roadmap (docs/plan) and design specs (docs/superpowers/specs)
```

`Cargo.toml` lists workspace `members` explicitly (no globs). A new crate must be added to `members`.

## Slice rules (spec section 3.2)

A slice is one crate under `crates/features/` owning one product area end to end: domain logic and service API, its SeaORM entities and queries, post-baseline migrations, REST routes and OpenAPI paths, player GraphQL types, job workers and cron, events, settings keys, tests, `PARITY.toml`, and its own `AGENTS.md`. Each exposes one value implementing the kernel `Feature` trait.

1. Slices depend on kernel crates freely.
2. A slice uses another slice only through its public service API, never its entities or tables. The dependency graph has no cycles.
3. Cross-slice reactions go through events where possible.
4. Slices are coarse, roughly one per Elixir context group. Avoid many thin slices.
5. API layers are thin: REST handlers and GraphQL resolvers call the service API and hold no business logic.

Every slice error enum implements `mydia_core::error::Classify`. Inject time through `mydia_core::clock::Clock`.

Array columns (`TextArray`) need the entity's `before_save` re-encode hook; bulk writes and filters on array columns go through a `mydia-db` dialect helper (to be added with the first consumer).

## Tests

```
cargo nextest run --workspace                      # all tests
cargo nextest run -p mydia-core                    # one crate
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

Database tests run on SQLite always, and on Postgres when `MYDIA_TEST_POSTGRES_URL` is set. The dev shell sets it to the worktree's own server (below). CI runs in the same shell and sets `MYDIA_REQUIRE_POSTGRES=1`, which makes a missing URL a failure.

## Dev environment (Nix)

`flake.nix` defines the dev shell (Linux only). It has the toolchain from `rust-toolchain.toml`, nextest, mold, Node 24, pnpm, Postgres 17 and Playwright's Chromium. Enter it with `direnv allow` (`.envrc`) or `nix develop`. Claude Code sessions load it through the SessionStart hook in `.claude/settings.json` (`scripts/agent-env`); a command run in a different worktree from the one the session started in gets that worktree's ports and Postgres. Without the hook, prefix commands with `nix develop -c`. CI runs every job in the same shell.

Entering the shell runs `scripts/dev-env`, which gives each git worktree its own state under `.dev/` (gitignored):

- **Ports.** `PORT` (used by `mydia serve`) is `20000 + (first 8 hex digits of sha256(worktree path) mod 400) * 10`. `VITE_PORT` (used by `pnpm -C web dev`, which proxies `/api` to `PORT`) is `PORT + 1`, and `MYDIA_PG_PORT` is `PORT + 2`.
- **Postgres.** Each worktree has its own server, started on shell entry. Its data lives in `.dev/pg/data`, and it listens on `127.0.0.1:$MYDIA_PG_PORT`, with the password in `.dev/pg/password`, and on a socket under `$XDG_RUNTIME_DIR/mydia-pg/`, with no password. `MYDIA_TEST_POSTGRES_URL` points at it. It is left unset when the server failed to start (for example, its port is taken), so tests never reach another worktree's server. It runs with `fsync=off`, because its data is disposable: delete `.dev/pg` to start over. `scripts/dev-pg` takes `status`, `stop`, `psql`, and `gc`, which stops servers of deleted worktrees and also runs on every shell entry. `eval "$(scripts/dev-pg serve-env)"` points `mydia serve` at a `mydia_dev` database. Otherwise it uses SQLite.
- **Build reuse.** A new worktree's `target/debug` is reflink-copied from the main checkout's, skipping `incremental/`. The copy only happens on a filesystem that supports reflink (btrfs, xfs) and when no build is running there.
- **Overrides.** `.dev/env.local` is sourced last. Use it, for example, to set `PORT` or `MYDIA_PG_PORT` when two worktrees land on the same slot; the shell warns when `PORT` is already bound.

Dev builds keep only line tables (`[profile.dev]` in `Cargo.toml`); set `CARGO_PROFILE_DEV_DEBUG=true` for full debug info. The scripts' tests are `nix develop -c scripts/test-dev-env.sh [case...]`.

## SPA (`web/`)

React + TypeScript (Vite), TanStack Router and Query, Tailwind 4 + daisyUI 5. `pnpm -C web build` writes `web/dist`, which the `mydia` binary embeds; debug builds fall back to a placeholder, release builds require the real dist.

- Feature folders mirror slices: `web/src/features/<slice>/` with its pages, tests and a `routes.tsx` registered in `web/src/router.tsx`.
- Call the API only through the generated `api` client (`web/src/api/client.ts`, openapi-fetch) inside TanStack Query hooks. No hand-written `fetch`, no hand-written response types.
- After changing a Rust handler or its OpenAPI schema, run `pnpm -C web gen:api` and commit `web/src/api/schema.d.ts` (CI fails if it is stale).
- Checks: `pnpm -C web test` (Vitest), `pnpm -C web build`, `pnpm -C web e2e` (Playwright; starts `mydia` on a temp SQLite DB and serves the built dist, so build first). The dev shell provides Chromium. `@playwright/test` is pinned to nixpkgs' Playwright, so bump both together: the shell warns when they differ. `MYDIA_E2E_CHROMIUM` still overrides the browser.

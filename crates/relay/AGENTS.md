# crates/relay

`mydia-relay`: the Rust port of the Elixir metadata relay (relay.mydia.dev), a drop-in replacement shipped as its own image (`Dockerfile.relay`, tags `relay-v*`). Spec: `docs/superpowers/specs/2026-12-16-metadata-relay-rust-design.md`. It depends on `mydia-core` and `mydia-db` only, is not a slice, and has no `Feature`. Configuration is the Elixir relay's environment variables (`src/config.rs`); `MYDIA_RELAY_ENV=prod` turns on the production boot checks.

## Modules (`src/`)

- `boot`, `config`, `state`, `main`: startup, env parsing, shared state, router assembly.
- `db`: SeaORM entities (incl. ErrorTracker tables), the Elixir schema baseline (`baseline/`) adopted or installed on boot.
- `cache`: response cache (Redis, byte-compatible ETF codec, in-memory fallback). `upstream`: the outbound client with Req/Finch retry rules. `proxy`, `subtitles`, `update_check`: the TMDB/TVDB/MusicBrainz/OpenLibrary/SubDL/GitHub routes.
- `pairing`, `backup`, `player_logs`, `feedback`, `crashes`: the storage-backed features.
- `dashboard` (askama `templates/`, CSS `assets/app.css`), `ops` (health, stats, metrics, client-config, middleware), `jobs`, `inspect`, `jason` (Jason-compatible JSON).

## Tests

```
cargo nextest run -p mydia-relay            # in the dev shell
MYDIA_REQUIRE_REDIS=1 cargo nextest run -p mydia-relay --profile ci
```

Each Redis test starts its own `redis-server` on a free port (`tests/support/own_redis.rs`; the dev shell has it on `PATH`, no service needed). Without one the test is skipped, and `MYDIA_REQUIRE_REDIS=1` (CI) makes that a failure. Upstreams are stubbed in-process (`tests/support`).

## Fixtures

`tests/fixtures/` and `baseline/` come from the Elixir relay at the commit in `parity/relay/COMMIT`: regenerate with `scripts/relay-fixtures.sh <mydia-repo>` (needs elixir/mix). Route lists: `scripts/relay-routes.sh`. CSS: `scripts/relay-css.sh`. Do not edit fixtures by hand.

## Replay

`devenv shell -- scripts/relay-replay.sh <mydia-repo>` runs the Elixir relay (a throwaway worktree at the pin plus `parity/relay/replay.patch`) and `mydia-relay` against one fake upstream, replays `parity/replay/relay.toml` and compares responses, data directories and upstream counts (`parity/relay/state.toml`). Manual; needs Elixir. See root `AGENTS.md`, "Differential replay".

## Parity

`crates/relay/PARITY.toml` is the ledger; evidence strings are nextest ids (`mydia-relay::<binary>::<test>`). Run `cargo run -p mydia-parity -- check --junit target/nextest/ci/junit.xml`. Cutover steps: `docs/relay/cutover.md`.

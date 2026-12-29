# crates/relay

`mydia-relay`: the Rust port of the Elixir metadata relay (relay.mydia.dev), a drop-in replacement shipped as its own image (`Dockerfile.relay`, tags `relay-v*`). Spec: https://board.mydia.dev/NEXT/pages/171. It depends on `mydia-core` and `mydia-db` only, is not a slice, and has no `Feature`. Configuration is the Elixir relay's environment variables (`src/config.rs`), apart from the dashboards' sign-in below; `MYDIA_RELAY_ENV=prod` turns on the production boot checks.

## Modules (`src/`)

- `boot`, `config`, `state`, `main`: startup, env parsing, shared state, router assembly.
- `db`: SeaORM entities (incl. ErrorTracker tables), the Elixir schema baseline (`baseline/`) adopted or installed on boot.
- `cache`: response cache (Redis, byte-compatible ETF codec, in-memory fallback). `upstream`: the outbound client with Req/Finch retry rules. `proxy`, `subtitles`, `update_check`: the TMDB/TVDB/MusicBrainz/OpenLibrary/SubDL/GitHub routes.
- `pairing`, `backup`, `player_logs`, `feedback`, `crashes`: the storage-backed features.
- `dashboard` (askama `templates/`; `shell.rs` and `layout.html` are the navigation and header every page shares, `ui.html` the shared pieces, `overview.rs` is `GET /`; CSS `assets/app.css`), `ops` (health, stats, metrics, client-config, middleware), `jobs`, `inspect`, `jason` (Jason-compatible JSON).

## Dashboard sign-in

`/`, `/feedback`, `/installs`, `/logs`, `/logs/raw` and `/errors` take a GitHub sign-in for members of the `getmydia` organization (`src/dashboard/auth.rs`), not Elixir's basic auth. The relay asks the `oauth2-proxy` at `DASHBOARD_AUTH_URL` about the request's cookies (202 lets it in) and sends a browser without a session to `DASHBOARD_SIGN_IN_URL`; other clients get a 401. Both variables must be set: otherwise the dashboards answer 503 and the relay still boots. Only a dev relay (`MYDIA_RELAY_ENV` unset or `dev`) with neither set leaves them open. `./dev relay logs` sends the session in `MYDIA_RELAY_COOKIE`, the browser's `_oauth2_proxy` cookie, or its whole `Cookie` header when a long session is split over numbered cookies.

## Tests

```
cargo nextest run -p mydia-relay            # in the dev shell
MYDIA_REQUIRE_REDIS=1 cargo nextest run -p mydia-relay --profile ci
```

Each Redis test starts its own `redis-server` on a free port (`tests/support/own_redis.rs`; the dev shell has it on `PATH`, no service needed). Without one the test is skipped, and `MYDIA_REQUIRE_REDIS=1` (CI) makes that a failure. Upstreams are stubbed in-process (`tests/support`).

## Fixtures

`tests/fixtures/` and `baseline/` come from the Elixir relay at the commit in `parity/relay/COMMIT`: regenerate with `scripts/relay-fixtures.sh <mydia-repo>` (needs elixir/mix). Route lists: `scripts/relay-routes.sh`. CSS: `scripts/relay-css.sh`, after a template gains a class or `assets/app.input.css` changes. Do not edit fixtures by hand.

## Replay

`devenv shell -- scripts/relay-replay.sh <mydia-repo>` runs the Elixir relay (a throwaway worktree at the pin plus `parity/relay/replay.patch`) and `mydia-relay` against one fake upstream, replays `parity/replay/relay.toml` and compares responses, data directories and upstream counts (`parity/relay/state.toml`). Manual; needs Elixir. See root `AGENTS.md`, "Differential replay".

## Parity

`crates/relay/PARITY.toml` is the ledger; evidence strings are nextest ids (`mydia-relay::<binary>::<test>`). Run `cargo run -p mydia-parity -- check --junit target/nextest/ci/junit.xml`. Cutover steps: `docs/relay/cutover.md`.

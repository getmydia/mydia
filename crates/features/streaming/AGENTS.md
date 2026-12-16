# streaming

Feature slice `streaming` (package `mydia-streaming`), mounted at `/api/v1/streaming`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `playback`, `player`, `streaming`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `audio_language_preferences`, `continue_watching_dismissals`, `playback_progress`, `subtitle_language_preferences`, `transcode_jobs`.

## Public API

`StreamingFeature` implements `mydia_http::Feature`; its only routes are the browser routes `/player` (below). `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2).

- Settings (`src/settings.rs`, returned by `settings()`): `const` defs for `streaming.max_transcode_height` (unset by default, placeholder `"no limit"`). Defaults and labels are Elixir's; read values with `Config::typed(&def)`.

## Player switch and web build (`src/player_switch.rs`, `src/player_web.rs`)

- `player_switch::enabled()` reads `ENABLE_PLAYER` once (`false`/`0` off; unset or empty on; any other value logs an error and turns the player off, where Elixir refuses to boot). `layer()` answers 404 for every player path while off: the GraphQL-shaped `PLAYER_DISABLED` JSON under `/api`, plain `Not Found` elsewhere. `is_player_path` lists the prefixes (whole segments): `/player`, `/api/graphql`, `/api/graphiql`, `/api/v1/{stream,hls,playback,download}`, `/api/v1/media/:id/thumbnails*`, `/api/player/v1`. The server applies the layer over the whole assembled router (`mydia_server::app_with_graphql`), so later routes need no gate; subtitles never depends on streaming. `set_for_test(bool)` overrides per thread (use a current-thread runtime).
- `GET /player`, `/player/`, `/player/*path`: build dir from `MYDIA_PLAYER_WEB_DIR` (read through the config env); none or no `index.html` is 404 everywhere. A regular file in the build is a public asset (as Elixir's `Plug.Static`): `cache-control: no-cache`, ETag = first 32 hex of the SHA-256, memoized by `(len, mtime)` and recomputed when the mtime is under 2 s old, `If-None-Match` 304, `.gz` sibling for `Accept-Encoding: gzip`. Everything else (and `index.html`) is the shell: needs a session (anonymous, or a bad session, is a 302 to `/auth/login?next=/player`), `no-store`, with `window.mydiaConfig` injected before `flutter_bootstrap.js`. Username, locale and a fresh token come from the kernel `SessionProfiles` hook that `accounts` registers; the token is the session cookie (else the bearer, else a fresh one). The JSON is `\u`-escaped for `<`, `>`, `&` inside the script (Elixir is not).

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.
- `playback_progress.watched` and `last_watched_at` are `NOT NULL` on Postgres but nullable on SQLite, so the entity has them as `Option`; always set them.

## Tests and ledger

- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-streaming`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

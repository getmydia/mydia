# streaming

Feature slice `streaming` (package `mydia-streaming`), mounted at `/api/v1/streaming`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `playback`, `player`, `streaming`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `audio_language_preferences`, `continue_watching_dismissals`, `playback_progress`, `subtitle_language_preferences`, `transcode_jobs`.

## Public API

`StreamingFeature` implements `mydia_http::Feature` with no routes. `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2).

- Settings (`src/settings.rs`, returned by `settings()`): `const` defs for `streaming.max_transcode_height` (unset by default, placeholder `"no limit"`). Defaults and labels are Elixir's; read values with `Config::typed(&def)`.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.
- `playback_progress.watched` and `last_watched_at` are `NOT NULL` on Postgres but nullable on SQLite, so the entity has them as `Option`; always set them.

## Tests and ledger

- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-streaming`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

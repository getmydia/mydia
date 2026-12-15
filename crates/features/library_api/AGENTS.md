# library_api

Feature slice `library_api` (package `mydia-library-api`), mounted at `/api/v1/library-api`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `library_api`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `library_revision_clock`, `media_item_revisions`.

## Public API

None yet. `LibraryApiFeature` implements `mydia_http::Feature` with no routes. `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2).

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.
- `media_item_revisions.changed_at` is written by database triggers (on SQLite as `YYYY-MM-DD HH:MM:SS.fff`). The entity reads it as `UtcMicros`; never write it or range-filter on it, order by `revision` instead (`tests/revisions.rs`).

## Tests and ledger

- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-library-api`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `tests/revisions.rs`: trigger-written `changed_at` reads back.
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

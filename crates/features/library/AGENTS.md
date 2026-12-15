# library

Feature slice `library` (package `mydia-library`), mounted at `/api/v1/library`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `import_candidates`, `library`, `library_search`, `media`, `storage`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `episodes`, `import_candidates`, `import_runs`, `media_file_episodes`, `media_files`, `media_items`, `media_segments`, `storage_backends`.

## Public API

None yet. `LibraryFeature` implements `mydia_http::Feature` with no routes. `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2).

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `media_items` and `media_segments` lost their `unique_key` attributes that include `type` (sea-orm-macros 2.0.4 cannot name a raw-identifier column in one); the database indexes are unchanged.

## Tests and ledger

- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-library`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

# system

Feature slice `system` (package `mydia-system`), mounted at `/api/v1/system`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `changelog`, `compatibility`, `crash_reporter`, `events`, `feedback`, `health`, `metrics`, `release`, `system`, `update_check`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `error_tracker_errors`, `error_tracker_meta`, `error_tracker_occurrences`, `events`.

## Public API

None yet. `SystemFeature` implements `mydia_http::Feature` with no routes. `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2).

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- String-array columns (`TextArray`) in `error_tracker_occurrences` are re-encoded for the backend in `before_save`: write them only through `ActiveModel` `insert`/`update`/`save`, and do not filter on them (see `mydia_db::types`).

## Tests and ledger

- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-system`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

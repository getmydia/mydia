# media_servers

Feature slice `media_servers` (package `mydia-media-servers`), mounted at `/api/v1/media-servers`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `media_server`, `sync`, `watch_sync`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `media_server_configs`, `media_server_user_links`, `remote_item_mappings`, `sync_runs`, `watch_sync_states`.

## Public API

None yet. `MediaServersFeature` implements `mydia_http::Feature` with no routes. `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2).

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.

## Tests and ledger

- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-media-servers`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

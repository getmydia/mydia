# downloads

Feature slice `downloads` (package `mydia-downloads`), mounted at `/api/v1/downloads`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `downloads`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `download_client_configs`, `downloads`, `path_mapping_configs`, `release_blacklist`.

## Public API

`DownloadsFeature` implements `mydia_http::Feature` with no routes. `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2). Depends on `library` (for its hook traits); `library` must never depend on this slice.

- `DownloadsActivity` (`src/activity.rs`) implements `mydia_library::hooks::DownloadActivity` over `downloads` and is registered by `provide` as `Arc<dyn DownloadActivity>`. Active: `completed_at` and `error_message` NULL. In flight (Elixir `Downloads.Queries.in_flight/1`): `imported_at`, `error_message`, `removal_requested_at`, `client_removed_at` NULL and (`import_failed_at` NULL or `import_next_retry_at` set). `in_flight_episodes` and `in_flight_items` match `episode_id` / `media_item_id`. Id lists are chunked by 500.

- Settings (`src/settings.rs`, returned by `settings()`): `const` defs for `downloads.monitor_interval_minutes` (default 2) and `downloads.min_seeders` (default 0, placeholder `"0"`). Defaults and labels are Elixir's; read values with `Config::typed(&def)`.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.

## Tests and ledger

- `tests/activity.rs`: the activity hook on both backends.
- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-downloads`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

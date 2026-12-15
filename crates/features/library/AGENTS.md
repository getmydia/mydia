# library

Feature slice `library` (package `mydia-library`), mounted at `/api/v1/library`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `import_candidates`, `library`, `library_search`, `media`, `storage`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `episodes`, `import_candidates`, `import_runs`, `media_file_episodes`, `media_files`, `media_items`, `media_segments`, `storage_backends`.

## Public API

`LibraryFeature` implements `mydia_http::Feature` with no routes. `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2).

- `Library` (`src/service.rs`; `Library::new(db, clock)`, cheap to clone, built per request) and `LibraryError` (thiserror, `Classify`; `Db`):
  - `files_reachable_under(library_path_id, new_root, sample) -> (checked, found)`: up to `sample` `media_files` of the library with a `relative_path`, each checked with `tokio::fs::metadata(new_root/relative_path)` (a leading `/` is ignored, like Elixir's `Path.join/2`). Used by `settings` when a library path changes.
  - `storage_backend_exists(name)`: whether a `storage_backends` row has this name.
- Settings (`src/settings.rs`, returned by `settings()`): `const` defs for `media.movies_path`, `media.tv_path`, `media.minimum_availability` (`announced in_cinemas released`, default `released`), `library.auto_repair_enabled` (true) and `library.auto_repair_threshold` (10); the `library.*` rows are stored with category `general`, since Elixir's `ConfigSetting` category enum has no `library`. Defaults and labels are Elixir's; read values with `Config::typed(&def)`.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.

## Tests and ledger

- `tests/library.rs`: the `Library` service on both backends.
- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-library`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

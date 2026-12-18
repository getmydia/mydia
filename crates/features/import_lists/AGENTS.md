# import_lists

Feature slice `import_lists` (package `mydia-import-lists`), mounted at `/api/v1/import-lists`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `import_lists`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `import_list_items`, `import_lists`.

## Public API

- `ImportListsFeature` implements `mydia_http::Feature`: `routes()`/`openapi()` are the admin REST API below; `provide` registers the TMDB `ImportListAddHook`; `workers` registers the scheduler, sync and auto-add workers; `cron` registers `*/15 * * * * Mydia.Jobs.ImportListScheduler`.
- `ImportListsService` (`src/service.rs`; views, inputs, presets, CRUD, item filters/counts, sync/backoff, duplicate checks, `test_connection`/`test_list`, `add_item_to_library`/`auto_add_items`, plus list-scoped `get_list_item`/`reset_list_item`/`ignore_list_item`) is built per request with `ImportListsService::from_state(&state)`. It attaches the `LibraryPathDirectory`, `QualityDirectory` and `ImportListAddHook` hooks from `Services`.
- `TmdbImportListAddHook` (`src/hook.rs`; registered as `Arc<dyn ImportListAddHook>`): fetches TMDB movie/show metadata through `mydia_metadata::Metadata`, adds the item and its TMDB episodes through `Library::add_media_trusting_library_path` (the path was validated when the list was saved), stores the content rating and derived age, stamps `seasons_refreshed_at` when every season loaded, links an existing row on a unique race, and appends a newly created item to a manual `target_collection_id`. `SIMPLIFIED(table:import_lists)`: TV uses TMDB metadata only (no TVDB enrichment) and does not pick a franchise library when `library_path_id` is unset; the target-collection insert writes `collection_items` through `mydia_collections::entities` because the Collections service has no internal add-by-id API.
- Jobs (`src/jobs.rs`): `IMPORT_LIST_SCHEDULER` (`queue: maintenance`, `max_attempts: 1`), `IMPORT_LIST_SYNC` (`queue: import_lists`, `max_attempts: 3`, unique 60 s on `import_list_id`), `IMPORT_LIST_AUTO_ADD` (`queue: import_lists`, `max_attempts: 3`, unique 120 s on `import_list_id`). Helpers: `enqueue_scheduler`, `enqueue_sync(jobs, id, SyncJobOptions { auto_add, schedule_in })`, `enqueue_auto_add(jobs, id, AutoAddJobOptions { schedule_in })`. The scheduler is a no-op when `ENABLE_IMPORT_LISTS` is off; sync skips missing/disabled lists as `Ok`, publishes `ImportListSyncCompleted` via the service, enqueues auto-add on success, and returns an error for retry on provider failure; auto-add processes pending items and treats a missing list as `Ok`.
- Providers (`src/provider/`): TMDB pages retry transient 5xx/408/425/429 and network failures three times with exponential backoff, as Elixir `Req`; `custom_url` follows up to 5 redirects itself so each hop passes the private-destination guard.
- `ImportListSyncCompleted` (`topic = import_lists.sync_completed`, admins).
- Settings/env: `ENABLE_IMPORT_LISTS` (routes return 403 `Import Lists is currently disabled` when off) and `IMPORT_LISTS_ALLOW_PRIVATE_DESTINATIONS`.

## REST API (`/api/v1/import-lists`, admin-only, `ENABLE_IMPORT_LISTS` gated)

All routes take `AdminUser` and check `ImportListsService::ensure_enabled()`. JSON bodies are the service views; validation errors are 422, conflicts 409, missing ids 404, and provider/library add failures 503.

- `GET /` (`enabled`, `media_type` filters), `POST /` (creates and enqueues an initial sync)
- `GET /presets`, `POST /presets/{preset_id}` (creates and enqueues an initial sync)
- `GET /{id}`, `PATCH /{id}`, `DELETE /{id}`, `POST /{id}/toggle`
- `POST /test-connection`, `POST /{id}/test`
- `POST /{id}/sync` (202 `{job_id, conflict}`), `POST /sync` (202 `{count}`, every enabled list)
- `GET /{id}/items` (`status`, `limit`, `offset`), `GET /{id}/items/count` (`status`), `GET /{id}/items/{item_id}`
- `POST /{id}/items/{item_id}/reset`, `.../ignore`, `.../add` (200 updated item view)
- `POST /{id}/items/add-pending` (200 `{added, failed}`)

The SPA page `/admin/import-lists` is ported (`page:/admin/import-lists` in `PARITY.toml`; component tests in `web/src/features/import_lists/ImportListsPage.test.tsx`).

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.
- `import_lists` has no `unique_key` for the (`type`, `media_type`) index: sea-orm-macros 2.0.4 cannot name a raw-identifier column in one.

## Tests and ledger

- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres.
- `tests/jobs.rs`: worker/cron registration and hook wiring, scheduler due-list and flag behavior, sync success/backoff/missing/disabled and auto-add enqueue, auto-add worker, enqueue unique/scheduling helpers.
- `tests/add_hook.rs`: TMDB movie/TV creation (episodes, metadata, references), target collection, duplicate linking, metadata failures, season failures, racing duplicate.
- `crates/server/tests/import_lists_api.rs`: full-app auth/disabled gating, CRUD/presets, test/sync routes, item filters/actions, add/add-pending, OpenAPI paths/schemas on SQLite and Postgres.
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

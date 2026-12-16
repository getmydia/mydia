# downloads

Feature slice `downloads` (package `mydia-downloads`), mounted at `/api/v1/downloads`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `downloads`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `download_client_configs`, `downloads`, `path_mapping_configs`, `release_blacklist`.

## Public API

`DownloadsFeature` implements `mydia_http::Feature`: it mounts `api::routes()` at `/api/v1/downloads`, serves `api::Doc` OpenAPI paths with `downloads_*` operation ids, registers settings, provides `Arc<Downloads>` and `Arc<dyn DownloadActivity>`, and registers the workers/crons. `Downloads` (`src/service.rs`) is the service façade; every handler in `src/api.rs` is thin and only parses/returns JSON. Errors use `DownloadsError` (`src/error.rs`), which implements `mydia_core::error::Classify`; time comes from injected `Clock`.

- `DownloadsActivity` (`src/activity.rs`) implements `mydia_library::hooks::DownloadActivity` over `downloads` and is registered by `provide` as `Arc<dyn DownloadActivity>`. Active: `completed_at` and `error_message` NULL. In flight (Elixir `Downloads.Queries.in_flight/1`): `imported_at`, `error_message`, `removal_requested_at`, `client_removed_at` NULL and (`import_failed_at` NULL or `import_next_retry_at` set). `in_flight_episodes` and `in_flight_items` match `episode_id` / `media_item_id`. Id lists are chunked by 500.
- Client configurations (`src/client_configs.rs`): CRUD/validation of `download_client_configs` (`ClientConfigInput`, `ClientConfigView`, `ClientSummary`) plus read-only `DOWNLOAD_CLIENT_<N>_*` runtime clients (DB shadows same name). `src/health.rs` implements client `test_connection` probing and the 5-minute cache (`HealthResult`).
- Download history/queue (`src/history.rs`, `src/queue.rs`, `src/removal.rs`, `src/client_removal.rs`): live-enriched `DownloadView` listing with `StatusFilter` semantics, create/read/update/delete, pause/resume/cancel/reject/clear/dismiss, retry import/regrab, async removal request + `RemoveDownload` execution, deferred remove-after-import with tracker-terms seeding guard.
- Release blacklist (`src/blacklist.rs`): add/upsert, list/count/reasons, block forever, delete, cleanup expired, active checks by `(indexer, guid/fallback_guid)` and `info_hash`, release identity helpers (`release_guid`/`release_guids`), download ban options.
- Path mappings (`src/path_mapping.rs`): DB CRUD, `PATH_MAPPING_<N>_*` runtime mappings (DB shadows same remote prefix), longest-prefix rewrite/mount-mismatch checks, bounded suggestion search and stored suggestion backfill. `SIMPLIFIED(path_mapping)`: mount roots are data-like `/proc/mounts` entries (or `MYDIA_PATH_MAPPING_ROOTS` env through `Config`), not intersected with configured library paths (owned by `settings`); YAML `path_mappings` lists are not parsed.
- Adapters (`src/clients/`): `DownloadClient` trait + registry for `qbittorrent`, `transmission`, `sabnzbd`, `nzbget`, `rtorrent`, `rqbit`, `blackhole`, `debrid` (providers `real_debrid`, `all_debrid`, `premiumize`, `tor_box`). HTTP uses `mydia_net::Client::direct()` (Elixir's `:direct` egress) with in-process fake-server tests; `SIMPLIFIED(debrid)` provider APIs are ported but the local CDN fetcher/streaming, `debrid_urls` persistence, provider-ready→local-download transition, rate limiter and seeding target are not ported.
- Settings (`src/settings.rs`, returned by `settings()`): `const` `SettingDef`s for all `downloads.*` and `built_in_torrent.*` config keys (19 defs, Elixir defaults/env/labels). Read with `Config::typed(&def)`. `SIMPLIFIED`: `built_in_torrent.seed_ratio` is represented as a string (no Float `SettingKind`); the managed built-in rqbit client itself is not ported.

### REST routes (all relative to `/api/v1/downloads`)

- Legacy client routes (any authenticated principal, Elixir shape): `GET /clients`, `GET /clients/{id}`, `POST /clients/{id}/test`, `POST /clients/refresh`; admin-only CRUD extensions: `POST /clients`, `PATCH /clients/{id}`, `DELETE /clients/{id}`.
- Queue lifecycle (authenticated): `GET /` (query `filter`/`status`, `media_item_id`, `episode_id`), `GET /history`, `GET /{id}`, `POST /{id}/pause`, `POST /{id}/resume`, `POST /{id}/cancel`, `POST /{id}/reject`, `POST /{id}/retry` (`{"kind":"import"|"regrab"}`), `POST /{id}/remove` (`{"kind":"cancel"|"clear"|"reject","delete_files":bool}` → 202), `POST /{id}/retry-removal`, `DELETE /{id}` (dismiss), `POST /clear-completed`.
- Path mappings and release blacklist (admin): `GET/POST /path-mappings`, `GET/PATCH/DELETE /path-mappings/{id}`, `GET /path-mappings/suggestions`, `GET/POST /release-blacklist`, `DELETE /release-blacklist/{id}`, `POST /release-blacklist/{id}/block-forever`, `POST /release-blacklist/cleanup`.

### Workers and crons (`src/jobs/`)

- `Mydia.Jobs.DownloadMonitor` — cron `*/2 * * * *`, queue `default`, max attempts 5, unique 120s incomplete. Polls enabled clients, marks completions and enqueues `Mydia.Jobs.MediaImport`, records failures into the release blacklist and deletes the row, flags missing/stale-grab/stuck/stalled downloads, rejects after soft-stall escalation, finishes deferred client removals and schedules the 15s adaptive fast-followup chain (7 steps). `SIMPLIFIED(download_monitor)`: pre-completion content check/auto-reject cap, rqbit early import, untracked/adoption scan and built-in seeding/disk-space/VPN policies are not ported; those are noted in `PARITY.toml`.
- `Mydia.Jobs.BlacklistCleanup` — cron `30 5 * * *`, queue `maintenance`, max attempts 3; deletes expired blacklist rows only.
- `Mydia.Jobs.RemoveDownload` and `Mydia.Jobs.RemoveClientTorrent` — queue `client_removals` (single slot), max attempts 5, infinite unique while incomplete; remove the client torrent and finish the row/removal error state.
- `Mydia.Jobs.PathMappingSuggestionBackfill` — queue `maintenance`, max attempts 3, unique 300s per worker; enqueued once from `after_start`, processes 25 unsearched mismatches per pass and schedules a 5s follow-up while work remains.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.

## Tests and ledger

- `tests/activity.rs`: the activity hook on both backends.
- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-downloads`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `tests/adapters.rs`: in-process fake HTTP servers for every HTTP adapter, tempdir round-trip for blackhole, provider APIs for all four debrid providers.
- `tests/service.rs`: client config CRUD/runtime env, path mappings CRUD/runtime env/suggestions + backfill, release blacklist CRUD/lookup/cleanup + cleanup job, removal request/clear-completed, retry import.
- `tests/monitor.rs`: DownloadMonitor completion/failure/missing/stale/stuck/stall/unreachable/client-removal flows and removal workers against a fake Transmission RPC server.
- `crates/server/tests/downloads_api.rs`: full-app route, shape, and role-gating coverage on both backends.
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

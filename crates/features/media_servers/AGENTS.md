# media_servers

Feature slice `media_servers` (package `mydia-media-servers`), mounted at `/api/v1/media-servers`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `media_server`, `sync`, `watch_sync`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `media_server_configs`, `media_server_user_links`, `remote_item_mappings`, `sync_runs`, `watch_sync_states`.

## Public API

- `MediaServers` (`src/service.rs`): the slice service API over `media_server_configs` / `media_server_user_links` / `sync_runs` and the watch-sync engine. Built per use with `MediaServers::new(db, config, events, clock, jobs)` or `MediaServers::from_state(&state)`; other slices must use this API, never the entities or tables.
  - Configs (`src/config.rs`): `list_configs`, `find_config`, `get_config`, `create_config`, `update_config`, `delete_config`; `ServerConfig` and `MediaServerConfigView`/`MediaServerConfigInput`. Validations mirror `MediaServerConfig.changeset/2` (`name`/`type`/`url` required, `type` inclusion `jellyfin`, unique `name`). Runtime (env `MEDIA_SERVER_<N>_NAME/TYPE/ENABLED/URL/TOKEN`, YAML `media_servers:`) entries are read-only with id `runtime::media_server::<name>` (`src/settings.rs`). Creating/updating a config queues `MediaServerLinkSeed` unless mappings were deliberately cleared. No `SettingDef`s are registered: Elixir's `media_servers` section is an embedded list, not scalar settings keys.
  - User links & mapping (`src/links.rs`): `list_links`, `get_link`, `upsert_link` (`UpsertOptions { only_new, claim_check }`), `update_link`, `delete_link`, `replace_links`, `list_remote_accounts`/`list_remote_account_views`, `discover` (case-insensitive username matching, only-new discovery), `apply_mapping` (validates one account per user, ignores unlisted accounts, mints no Jellyfin token, queues a server-mode sync when links remain). One Mydia user per remote account is enforced on writes; runtime ids return `ReadOnly`.
  - Sync runs (`src/sync_runs.rs`): `start_run`, `finish_run`, `record_run`, `record_skip`, `skip_run`, `last_run`, `last_successful_run_started_at`, `prune_sync_runs`, `list_sync_runs`.
  - Watch sync (`src/watch_sync/`): pure `reconciler::{resolve, merge_remotes}`; `Provider` trait, `JellyfinProvider`, `WatchSyncEngine::sync` (mapping crawl with auto/force/skip, 24h cursor with 15m overlap, three-way reconcile, direction filtering, multi-copy folding, snapshot persistence with `remote_item_mappings` and `watch_sync_states`). `Jellyfin` (`src/client.rs`) talks to Jellyfin through `mydia_net::Client` (`/System/Info`, `/Library/Refresh`, `/Users`, paged `/Items`, `/UserPlayedItems`/legacy `/Users/{id}/PlayedItems`, `/UserItems/{id}/UserData`) with `X-Emby-Token` + `Authorization: MediaBrowser Token=...`; only `jellyfin` is supported, other types are `UnsupportedProvider`.
- `MediaServersHealth` (`src/health.rs`, registered in `Services`): 5-minute cached health checks (`check_health(id, force)`, `status_map`), `probe` for unsaved configs; `start` spawns the 5-minute checker and immediate check, `stop` aborts it.
- Jobs/cron (`src/jobs/`): workers `Mydia.Jobs.MediaServerLinkSeed` (`integrations`, max_attempts 3, unique 120s on `config_id`), `Mydia.Jobs.MediaServerWatchedSync` (`integrations`, max_attempts 3; modes `all_enabled`, `server`, individual with `config_id`/`user_id`/`link_id`; skip reasons `server_disabled`, `sync_disabled`, `unsupported_provider`, `no_token`, `seeding_links`, `no_user_mapping`, `link_not_found`, `link_user_mismatch`, `link_identity_missing`, `missing_remote_user_id`, `missing_user_token`, `link_seeding_failed`, `no_matching_users`), and `Mydia.Jobs.SyncRunCleanup` (`maintenance`, max_attempts 3, 30-day default retention). Cron: `*/30 * * * *` `MediaServerWatchedSync` `{"mode":"all_enabled"}` and `0 4 * * *` `SyncRunCleanup`. No boot enqueue; the only boot behaviour is the health checker in `start`.
- REST (`src/api.rs`, all `AdminUser`): `GET/POST /configs`, `POST /configs/test`, `GET/PATCH/DELETE /configs/{id}`, `POST /configs/{id}/test`, `GET /health`, `GET/POST /configs/{id}/links`, `PATCH/DELETE /configs/{id}/links/{link_id}`, `GET /configs/{id}/accounts`, `PUT /configs/{id}/mapping`, `POST /configs/{id}/sync`, `GET /configs/{id}/sync-runs`, `GET /sync-runs`, `GET /configs/{id}/watch-sync`, `POST /configs/{id}/watch-sync/trigger`. OpenAPI operation ids are `media_servers_*`. Error bodies use `ApiError` (`{"error":{"code","message"}}`); `ReadOnly` is 403, conflicts 409, invalid 422, missing 404.
- Kernel change: `crates/kernel/net/src/raw.rs` adds `Method::{Put, Patch, Delete}` to `RawRequest` (Jellyfin `mark_unplayed` needs DELETE with headers/query); additive and API-compatible.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.
- `media_server_user_links` also has a partial unique index on `(media_server_config_id, remote_user_id)`; writes check claims explicitly and map unique violations, and `replace_links` clears kept rows' `remote_user_id` before rewriting so swaps work.
- `remote_item_mappings` and `watch_sync_states` have no `unique_key`s: each has two unique indexes sharing columns, and a SeaORM column holds only one key. Their upserts use explicit `OnConflict` targets / read-then-update.

## Deliberate approximations (`SIMPLIFIED`)

- Declared runtime media servers with invalid fields are skipped with a warning instead of refusing boot (`src/settings.rs`).
- Watch-sync local writes go through streaming's public `Playback::{update, mark_watched, mark_unwatched}`; there is no authoritative watched flag or remote `last_watched_at` (`Playback::update` can auto-mark at 90% and stamps now), and `duration_for` uses the local file's duration or position instead of any user's stored progress duration (`src/watch_sync/engine.rs`). A full port adds an authoritative `save_progress` and cross-user duration lookup to `streaming`.
- `SyncRunCleanup` uses the 30-day default; Elixir's `Application.get_env(:mydia, :sync_run_retention_days)` has no config/env surface here (`with_retention_days` exists for tests).

## Tests and ledger

- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres.
- `tests/config_links.rs`: config validation/CRUD, env/YAML runtime entries, link claim/swap/runtime rules, mapping and discovery against an in-process fake Jellyfin server.
- `tests/client.rs`: Jellyfin endpoints, auth headers, paging, played/unplayed fallback, position ticks, connection/scan and error classification against an in-process fake HTTP server.
- `tests/watch_sync.rs`: reconciler rules, engine imports/exports, directions, multi-copy folding/push failures, mapping crawl/prune, cursor/new-mapping full listing and episode mapping.
- `tests/jobs.rs`: worker/cron registration, link seeding outcomes, watched-sync fan-out/skips/claim restore/misconfigured skip, and sync-run cleanup.
- `crates/server/tests/media_servers_api.rs`: full-app auth/error shapes and all routes on SQLite and Postgres when `MYDIA_TEST_POSTGRES_URL` is set.
- Run `cargo nextest run -p mydia-media-servers`, `cargo nextest run -p mydia-server --test media_servers_api`, `cargo clippy -p mydia-media-servers --all-targets -- -D warnings`.
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns (`page:/admin/media-servers` stays `todo` for the SPA wave). Check with `cargo run -p mydia-parity -- check`.

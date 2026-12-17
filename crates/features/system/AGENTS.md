# system

Feature slice `system` (package `mydia-system`), mounted at `/api/v1/system`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `changelog`, `compatibility`, `crash_reporter`, `events`, `feedback`, `health`, `metrics`, `release`, `system`, `update_check`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `error_tracker_errors`, `error_tracker_meta`, `error_tracker_occurrences`, `events`.

## Public API

`SystemFeature` implements `mydia_http::Feature`. `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2).

- Activity log. Slices publish `mydia_events::activity::ActivityRecord`; `recorder` (spawned by `start`) validates each like Elixir's `Event.changeset/2` (category `^[a-z_]+$`, type `^[a-z_]+\.[a-z_]+$` and in `activity::KNOWN_TYPES`, copied from `Presentation`'s `@entries`; actor type `user|system|job` with an actor id; metadata a map), drops invalid ones with an error log, and inserts the rest into `events` in batches (100 rows or 200 ms after a batch's first record). A reader task moves records from the bus to a pending queue (at most `MAX_PENDING` = 5000; the oldest is dropped beyond, logged at the next flush, as Elixir's `@max_buffer`) and a writer task stores it, so a slow insert never makes the reader lag; `ActivityRecord::MIN_CAPACITY` (10 000, Elixir's `@max_mailbox`) sizes its bus channel for bulk edits. `provide` registers a slot for the `recorder::Recorder`; `stop` calls `Recorder::shutdown`, which stores everything pending (up to 10 s). After the insert it publishes `ActivityCreated { event: ActivityView }` (topic `activity.created`) with the audience from `visibility::audience`. A new event type must be added to `KNOWN_TYPES` (and the SPA presentation table) before it can be recorded.
- `System::activity(&Principal, ActivityQuery)`: the feed (`ActivityLive.Index`), 50 per page, `inserted_at desc, id desc`, without `FEED_HIDDEN_TYPES`, scoped by `visibility::scope` (guests: `media_item.added|removed` and their own `playback.started|finished|unwatched`). `today`/`yesterday` are days in the principal's zone. The page lists the filter chips the viewer may use.
- `System::status(&Db, &ConfigHandle)`: the admin status figures. The database size comes from `mydia_db::dialect::database_size`; download client and indexer counts stay null (the SPA counts them through the downloads and indexers APIs). `SystemInfo` also carries the Rust compiler version (`runtime_version`, from `build.rs`, where Elixir shows its Elixir version) and the update check's `available_update`.
- Routes: `GET /api/v1/system/activity` (signed in), `GET /api/v1/system/changelog` (signed in), `GET /api/v1/system/status` (admin), `GET /api/v1/system/playback-stats` (admin), `GET /api/v1/system/errors` + `/{id}` + `/{id}/{resolve,unresolve,mute,unmute}` + `DELETE /{id}` (admin), `GET /api/v1/system/jobs` + `/{id}` + `/{id}/{retry,cancel,discard}` + `GET /jobs/schedule` (the kernel `Crontab` with next/latest run and stats) + `POST /jobs/trigger` (admin); browser routes `GET /health` (no auth; `version` is `compat::server_version()`, the app version with `*<commit>`, never the crate version), `GET /metrics` (Prometheus 0.0.4 when `MYDIA_METRICS_ENABLED` is exactly `true`, `1`, `yes` or `on` and `MYDIA_CLI_MODE` is not exactly `true`, else 404), `GET /admin` (admin 301 to `/admin/status`), `GET /admin/transcodes` (admin 301 to `/admin/dashboard`). `/admin/errors` is an SPA page served by the fallback (admin guard in the router) backed by `/api/v1/system/errors`.
- Background jobs and cron: `Mydia.Jobs.EventCleanup` (`0 2 * * 0`, `maintenance`, deletes `events` older than 90 days) and `Mydia.Jobs.UpdateCheck` (`0 6 * * 1`, `maintenance`, also scheduled 10–60 min after boot in `after_start`, spreads 24h and posts `{install_id, version, arch, db}` to `METADATA_RELAY_URL/update-check`).
- Bundled changelog: `build.rs` embeds `priv/changelog/*.md` sorted newest semver first; `changelog::entries` renders safe HTML and marks `unseen` against the caller's stored last-seen version (or an explicit `?since=`); `GET /api/v1/system/changelog` advances `user.last_seen_changelog_version` through the `ChangelogSeen` hook implemented by accounts.

- `System::playback_stats(days)` / `GET /api/v1/system/playback-stats?days=30` (admin; `days` 1..365): `{plays_per_day: [{date, count, movies, episodes}], recent_plays: [{user_id, resource_type, resource_id, played_at}]}` from `playback.started` rows (`Playback.Stats`). Days are UTC dates, dense and oldest first (Elixir uses the host offset). `recent_plays` (newest first by `inserted_at, id`, one per viewer and title, 15) holds references, not titles, because titles belong to `library`; the SPA resolves them and a deleted title is not dropped here.
- Settings (`src/settings.rs`, returned by `settings()`): `const` defs for `crash_reporting.enabled` (default false; `db_over_env`: a stored row wins over `CRASH_REPORTING_ENABLED`), `feedback.enabled` (true, no variable) and `update_check.enabled` (true, `UPDATE_CHECK_ENABLED`, category `general`). Defaults and labels are Elixir's; read values with `Config::typed(&def)`.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.
- String-array columns (`TextArray`) in `error_tracker_occurrences` are re-encoded for the backend in `before_save`: write them only through `ActiveModel` `insert`/`update`/`save`, and do not filter on them (see `mydia_db::types`).

## Tests and ledger

- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-system`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `tests/activity.rs` (recorder, feed, visibility, date presets) and `tests/status.rs` (status, `/health`). Tests that need sessions or another slice's records are in `crates/server/tests/system_api.rs`.
- e2e: `web/e2e/system.spec.ts` (`/activity` after a library edit, `/admin/status`, non-admins redirected from admin pages).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.
- Ledger status: `serverCompatibility` is `verified`; `/admin/dashboard` stays `ported` (generic "Episode" titles in Recent Activity, UTC day buckets; the Dashboard and Remote Access tabs show without Elixir's player-enabled gate); `/admin/errors` is an SPA page backed by `/api/v1/system/errors`. The dashboard's `/api/v1/streaming/dashboard` session list covers HLS, direct play and remux sessions (`mydia-streaming`), matching `Streaming.list_active_sessions/0`.

## Player GraphQL

`SystemQuery.serverCompatibility` (`src/graphql.rs`, public). `compat::server_version()` (re-exported from `mydia_http::server_version`, which `/api/v1/health` also uses) is compile-time `BUILD_VERSION` (`0.0.0-dev` when unset) plus `*<first 7 of BUILD_COMMIT>`; `GET /health` and the `mydia_build_info` metric report the same string. The player versions are `0.9.0`. `hooks::InstanceIdentity` (`instance_id() -> Option<String>`, implemented by `remote_access`) supplies `instanceId`; null without it. `tests/graphql.rs`.


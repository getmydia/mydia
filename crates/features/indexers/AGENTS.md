# indexers

Feature slice `indexers` (package `mydia-indexers`), mounted at `/api/v1/indexers`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `indexers`, `search`, `upgrades`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `cardigann_definitions`, `cardigann_search_sessions`, `indexer_configs`, `indexer_search_events`, `search_backoffs`, `tracker_rule_configs`, `tracker_sightings`.

## Public API

- `IndexersFeature` implements `mydia_http::Feature`:
  - `settings()` registers `cardigann.engine` (select builtin/prowlarr, `CARDIGANN_ENGINE`, default `builtin`, category `cardigann`), `flaresolverr.{enabled,url,timeout,max_timeout,max_concurrent_requests}` (section `flaresolverr`), and `upgrades.{sweep_enabled,sweep_batch_size}` (section `general`).
  - `provide()` registers `Arc<IndexersService>` in `Services` (CRUD, health cache/failures/rate limiter in process memory, search fan-out, Cardigann definitions/sync/health, tracker rules/sightings, search stats).
  - `workers()`/`cron()` register `Mydia.Jobs.DefinitionSync` (`0 3 * * *`), `CardigannHealthCheck` (`45 * * * *`), `IndexerStatsCleanup` (`45 4 * * *`), `MovieSearch` (`0 * * * *` mode `all_monitored`), `TVShowSearch` (`*/30 * * * *` mode `all_monitored`), `UpgradeSweep` (`0 1 * * *`) and `UpgradeFinalize` (no cron).
- Hooks for cross-slice dependencies live in `hooks`: `ReleaseBlacklist` (search result -> active download blacklist filter), `DownloadGrab` (selected search result -> downloads grab) and `UpgradeFinalize` (media file finalize). `downloads` registers both `DownloadGrab` and `ReleaseBlacklist` in `Services` (`DownloadsGrab`, backed by `Queue.initiate_download/2`, and `DownloadsReleaseBlacklist`, backed by `Blacklists.reject_blacklisted/2`); `UpgradeFinalize` has no owner yet. Search workers resolve the hooks from `Services`; a missing grab hook is a wiring error while a missing blacklist hook skips filtering with a debug log.
- `IndexersService::from_state(&AppState)` is the service entry point. `IndexersService::search_all(query, &SearchAllOptions)` runs configured indexers + enabled Cardigann definitions (when `ENABLE_CARDIGANN=true`), applies tracker query caps/cooldowns/429 ladders, records `indexer_search_events` and `tracker_sightings`, deduplicates/ranks, and returns `SearchAllResult { results, indexer_errors, indexers_searched }`. It populates adapter `SearchOptions` (`min_seeders`, `max_results` as `limit`, `categories` and the `interactive` flag); `/search` passes `interactive: true` like Elixir's `ManualSearch`, while background jobs keep Cardigann's validity rule (drops releases with no mapped category or zero size).
- Automatic search selection is shared by `MovieSearch` and `TVShowSearch`: `selection` builds `RankingOptions` through the `QualityDirectory` hook (`QualityProfileResolver` fallback to the instance default, custom formats, server audio policy from `downloads.audio_language`, identity target, tags), `ranking` ports `ReleaseRanker`/`SearchScorer`/`RankingOptions`/`ProfileLimits` and `build_filter_stats`, `release_validator` ports `ReleaseValidator`, `release_identity` ports `ReleaseIdentity`/`Target` with a reduced release-name parser, and `grab_delay` ports `GrabDelay`. `jobs` applies the blacklist hook and `downloads.min_seeders` first, then ranks, applies grab delay (emitting `search.deferred` and scheduling a `recheck` job when the `Jobs` service is available), emits `search.completed`/`search.filtered_out`/`search.no_results`/`download.failed` activity records through `search_events`, and records backoff applied/reset events.
- `adapters::{search, test_connection, get_capabilities, list_prowlarr_indexers, list_paused_indexers}` dispatch Newznab, Jackett, Prowlarr and the built-in Cardigann engine (`adapters::cardigann::search_defined`). Adapter configs come from `configs::IndexerConfigRecord`.
- `configs::ConfigStore` owns indexer config and tracker rule DB CRUD + read-only runtime env (`INDEXER_<N>_*`, `TRACKER_RULE_<N>_*`) merge/validation; `sightings` owns effective tracker terms/query caps/sightings; `backoff` owns `search_backoffs`; `stats` owns search event recording/summary/prune; `ranking` owns dedup and scoring, plus `score_all_with_reasons`/`build_filter_stats`; `release_validator`, `release_identity`, `profile_limits`, `grab_delay` and `selection` implement the shared automatic-search selection pipeline; `category` owns Torznab category mapping.

## REST routes (`/api/v1/indexers`)

- Elixir-compatible, `CurrentUser` (any authenticated user, per `MydiaWeb.Api.IndexerController`): `GET /`, `GET /{id}`, `POST /{id}/test`, `POST /{id}/reset-failures`, `POST /refresh`. Shapes follow Elixir (`{data: ...}`, masked `api_key: "***"`, `{message: ...}`, 404 `{error: "Indexer not found"}`).
- Additional admin-page/search routes (`AdminUser` unless noted):
  - `POST /`, `PATCH /{id}`, `DELETE /{id}` — indexer config CRUD.
  - `GET /search?q=&min_seeders=&max_results=&library_type=&categories=&indexer_ids=&deduplicate=` (`CurrentUser`), `GET /search/stats?window=day|week`, `GET /search/failures?indexer_id=&limit=`.
  - `GET /categories` (`CurrentUser`).
  - `GET|POST /tracker-rules`, `GET|PATCH|DELETE /tracker-rules/{id}`, `GET /trackers`.
  - `GET /cardigann/definitions`, `GET /cardigann/summary`, `POST /cardigann/sync`, `GET /cardigann/definitions/{id}`, `POST .../add|remove|enable|disable|test`, `PUT .../config`, `PUT .../flaresolverr`.
  - `GET /prowlarr/{id}/indexers`.
- Every `utoipa::path` has a globally unique `operation_id = "indexers_<verb>_<noun>"`; `api::Doc` is merged under `/api/v1/indexers`.

## Deliberate approximations (`SIMPLIFIED` markers in source and `PARITY.toml`)

- Cardigann built-in engine implements Prowlarr v11 YAML search over HTML/JSON/XML with template/filter/category/result transformation and mirror failover. Ported parity behavior: release validity filtering and `min_seeders`/`min_size`/`max_size`/`limit` options, URL-encoded path template values (query/form inputs stay raw and are encoded by the HTTP client), status-specific Cloudflare challenge detection and block-page fingerprinting, `requestDelay` throttling, `followredirect` (definition and per path), `allowEmptyInputs` and failed-render input omission, the desktop Chrome default User-Agent with definition override, and `.Query` IMDB/IMDBIDShort/TMDB/TMDBID/TVDB/TVDBID aliases. Not ported: Prowlarr wasm guest engine (selecting `cardigann.engine=prowlarr` falls back to builtin), login/post-login flows and `cardigann_search_sessions`, FlareSolverr clearance, non-UTF-8 charset transcoding, `replaces`, and some selector/date/filter edge semantics.
- Search fan-out currently runs targets sequentially; tracker grab caps and stale-grab checks cannot read the downloads slice's table, so they rely on sightings/rules only.
- `UpgradeSweep` and `UpgradeFinalize` depend on `Mydia.Upgrades`, which is not ported; they register/expose hook seams and return explicit errors when enabled without an implementation. `MovieSearch`/`TVShowSearch` upgrade modes return an explicit unported error.
- Automatic search selection: `MovieSearch`/`TVShowSearch` still miss minimum-availability/release-date gating, `blocked_release_tokens`, alternate titles and per-item `download_audio_language` (the Library `ApiItem` does not expose them; identity uses the item title only and audio ranking uses `downloads.audio_language`), cron pending-recheck filtering, season-pack pre-filter/fallback/air-date/specials rules and Upgrades eligibility. Identity/season-pack release-name parsing uses a reduced parser in `release_identity` instead of the V3 `ReleaseParser`. A missing `ReleaseBlacklist` hook skips blacklist filtering with a debug log instead of failing, while the production `downloads` slice registers one.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.
- String-array columns (`TextArray`) in `indexer_configs` are re-encoded for the backend in `before_save`: write them only through `ActiveModel` `insert`/`update`/`save`, and do not filter on them (see `mydia_db::types`).
- `search_backoffs` has no `unique_key`: its unique index differs between backends (Postgres uses `COALESCE(season_number, -1)`).

## Tests and ledger

- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres.
- `tests/configs.rs`: indexer/tracker-rule CRUD + validation, runtime env merge, tracker sightings/effective terms, search backoff schedule.
- `tests/adapters.rs`: Newznab/Jackett/Prowlarr/Cardigann against in-process fake HTTP servers, Cardigann templates/filters/JSON/XML/HTML, URL-encoded path templates, release validity/search filters, Cloudflare/block-page detection, requestDelay/followredirect/allowEmptyInputs options, User-Agent default/override, `.Query` id aliases, category mapping, dedup/ranking.
- `tests/jobs.rs`: settings defs, cron/worker defs, DefinitionSync upsert/skip, Cardigann health job, stats cleanup, MovieSearch/TVShowSearch search-side + `DownloadGrab` hook seam (the production downloads hook is covered in `mydia-downloads::tests/grab.rs`), shared ranking pipeline over the jobs (profile limits, preferred resolutions, identity mismatch, blacklist hook, custom format rejection, audio policy, grab delay/re-check scheduling, filtered-out/deferred/download-failed activity events and backoff), UpgradeSweep/Finalize error and hook seams, service search/stats/sightings (including Cardigann SearchOptions population and interactive manual-search validity).
- `tests/selection.rs`: pure database-free tests for `RankingOptions`, `ReleaseRanker` ordering (profile resolution preference over first-result seeders, zero title match), `ProfileLimits` rejection/manual sink, `ReleaseIdentity` removal, custom formats and audio policy ranking, `GrabDelay` decisions and TV episode identity penalty.
- `crates/server/tests/indexers_api.rs`: auth/shapes/CRUD/health for Elixir routes, search, tracker rules, Cardigann definitions, stats on SQLite (and Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

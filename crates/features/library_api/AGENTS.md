# library_api

Feature slice `library_api` (package `mydia-library-api`), serving Elixir's Library GraphQL API (`MydiaWeb.LibrarySchema`) at `GET`/`POST /api/library/graphql`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `library_api`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `library_revision_clock`, `media_item_revisions`.

## Public API

`LibraryApiFeature` (routes, the `EnvKey` service, the revision clock task); `schema::{schema, sdl, execute, to_json}`; `revisions` (cursor codec, `catch_up`) and `entities` are public for this crate's tests; other slices must not use them (spec §3.2 rule 2).

## Schema (`src/schema/`)

- A second async-graphql schema, separate from the player's. `tests/sdl.rs` compares the whole SDL and every description with `parity/graphql/library.graphql` (copied by `scripts/sync-graphql-contract.sh`).
- Auth (`src/http.rs`): only the `x-api-key` header counts (no `?api_key=`, cookie or bearer). `LIBRARY_API_KEY` (trimmed; blank is none; under 32 characters aborts boot in `provide`) is compared in constant time and acts as `AuthMethod::LibraryEnvKey` (nil user, activity actor `system`/`library_api_key`). Otherwise `Authenticator::library_api_key` (accounts): the key needs the `admin` permission and an admin owner (403 `This key cannot use the Library API`); failed lookups count in bucket `library_api:<ip>` (10/hour, then 429). Phoenix's `accepts ["json"]` is a 406. `Principal.actor_opts/1` maps each principal to `(actor_type, actor_id)`: `system`/`library_api_key` for the environment key, `user`/<user id> for a database key; `cancelDownload`/`rejectRelease` (and the other writes) pass both through to the slice APIs.
- Errors: Absinthe texts via `errors::absinthe_compat`; errors keep `extensions: {code}`. A failing non-null root field (`non_null`) nulls the whole `data`, as Absinthe; nullable fields null only themselves.
- Complexity: `max_complexity: 2000` with `ComplexityLimit::with_root_costs` (lookup/addMovie/addTvShow 20, downloads 50, the paged feeds `clamp(first, 1, 200) * child`, defaults 50/100).
- Data comes only from other slices' service APIs: `Library::{api_items, find_by_external_id, episode_show, items_crossing, library_status}`, `Library::{add_media, delete_media_item, upsert_episodes, apply_initial_season_monitoring, mark_seasons_refreshed}` and the library edits (monitoring), `Metadata::{search, fetch, fetch_by_ref}`, `Downloads::{list_downloads_with_status, get_download, cancel_download, reject_release}`, the `mydia_indexers::jobs::{MOVIE_SEARCH, TV_SHOW_SEARCH}` worker definitions through `Jobs`, `System::event_feed`, `mydia_quality::profiles::profile_names`, the `LibraryPathDirectory` hook.
- `mediaItemChanges`: one revision marker per item (database triggers), cursor `base64url("v1:<revision>")`; deleted items are tombstones; an empty page echoes `after`. `MediaItem.updatedAt` is the marker's `changed_at`. `events`: cursor `base64url("<iso8601>|<uuid>")`, events younger than 35 s withheld, the 14-type catalog in `src/event_feed.rs`.
- `lookup`: searches `Metadata::search` and batch-hydrates `inLibrary` items via `Library::library_status` + `LibCtx::items`.
- Writes: `downloads` lists/enriches through `Downloads::list_downloads_with_status` with `bounded: true` (Elixir's per-client ~2 s wait, parallel polls and last-known-status cache) and hydrates `mediaItem`/`episode` through the item/revision helpers; `cancelDownload`/`rejectRelease` call the downloads queue lifecycle with both actor type and id; `searchMediaItem`/`searchSeason`/`searchEpisode` queue `MovieSearch`/`TVShowSearch` with Elixir's args; `addMovie`/`addTvShow` resolve full metadata through uncached `Metadata::fetch_by_ref` (as `Media.Add`; TVDB/TMDB show source derivation and TVDB title search), insert through `Library::add_media`, store the content rating and derived age, place a movieless-library add beside its franchise through `Library::franchise_library`, and fetch episodes inline when the metadata `EpisodeFetch` job cannot be enqueued; `removeMediaItem` deletes through `Library::delete_media_item`. Ledger `ported` entries note the remaining approximation (cross-slice client-torrent/subtitle cleanup hooks).

## Revision clock (`src/revisions.rs`)

`catch_up(db, library, today)` marks items whose episode air date or movie release date fell in `(watermark, today]` and moves the `library_revision_clock` watermark in one transaction. It runs via `Mydia.Jobs.LibraryRevisionClock` (`maintenance`, `max_attempts: 5`, cron `5 0 * * *`) and once at startup in `after_start`. The Rust baseline does not seed the singleton row; the first sweep inserts it with today.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.
- `media_item_revisions.changed_at` is written by database triggers (on SQLite as `YYYY-MM-DD HH:MM:SS.fff`). The entity reads it as `UtcMicros`; never write it or range-filter on it, order by `revision` instead (`tests/revisions.rs`).

## Tests and ledger

- `tests/downloads.rs`: `cancelDownload`/`rejectRelease` activity actor attribution for the environment key and a database key, and `Query.downloads` bounded polling with cached stale status.
- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-library-api`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `tests/revisions.rs`: trigger-written `changed_at` reads back.
- `tests/clock.rs`: the revision clock sweep. `tests/sdl.rs`: the SDL gates.
- `crates/server/tests/library_graphql.rs`: the endpoint through the full app (auth, queries, feeds, mutations, complexity).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

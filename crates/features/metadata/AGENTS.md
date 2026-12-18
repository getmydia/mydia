# metadata

Feature slice `metadata` (package `mydia-metadata`), mounted at `/api/v1/metadata`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `metadata` (`Mydia.Metadata`, the metadata-relay provider, its structs, cache and `ProviderIdRegistry`), plus `Mydia.Accounts.DiscoverIgnores` and the `/discover` LiveView. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `discover_ignored_titles`.
- Settings (`src/settings.rs`): `metadata.language` (`METADATA_LANGUAGE`, default `en-US`; `settings::language(&Config)` treats values outside 2..16 characters as unset). The relay URL is `METADATA_RELAY_URL` from the environment only (`settings::relay_url`, default `https://relay.mydia.dev`), as in Elixir.

## Public service API

`Metadata` (`src/service.rs`): cheap to clone; `Metadata::new(db, clock, config)`, or `Metadata::from_state(&AppState)`, which returns the instance `provide` registered (one shared cache) and builds one otherwise. Every outbound call goes through `mydia_net::Client` (proxy rules of `Mydia.Net`) to the metadata relay, with Elixir's cache keys and TTLs in an in-process cache (`src/cache.rs`, `Clock`-based). Errors are `MetadataError` (`Classify`: `NotFound` 404, `InvalidRequest`/`InvalidConfig` 422, `Api`/`Network`/`Parse` 503, `Db` 500). No retries: a failure is returned at once and never cached.

- `search(query, &SearchOptions) -> Vec<SearchResult>` (`search_cached/3`, 1 h): movies on TMDB; shows on TVDB unless `provider: Some(Provider::Tmdb)`.
- `fetch(Ref, &FetchOptions) -> MediaMetadata` (`fetch_by_ref_cached/3`, 1 h) and `fetch_by_ref(Ref, &FetchOptions) -> MediaMetadata` (uncached `fetch_by_ref/3`, used by refresh, `EpisodeFetch` and `Media.Add` so an update inside the hour never reads a warm entry): `Ref::tmdb(603)`/`Ref::tvdb(81189)`; TVDB answers are transformed to TMDB's shape (cast linked to TMDB people, videos and rating fallbacks), `season_order` picks the TVDB ordering. A TMDB ref without `media_type` is fetched as a movie unless the `ProviderIdRegistry` knows it is a show. `default_append_to_response(kind)` is the full-detail resource list.
- `fetch_season(Ref, n, &SeasonOptions) -> SeasonData` (24 h; TVDB needs `tvdb_season_id`), `invalidate_season`, `tvdb_raw_seasons`, `available_orderings`, `tvdb_ordering_episodes`. `MetadataRefresh`, `EpisodeFetch`, `AiringEpisodeRefresh` and `fetch_episodes_inline` invalidate each season's cache before their refresh fetch (`EpisodeSync.refresh_episodes_for_tv_show/2`, `refresh_seasons/3`); non-refresh `fetch_season` reads stay cached.
- `fetch_images(Ref, &ImageOptions) -> ImagesResponse`, `fetch_collection(id, language)`, `fetch_recommendations(tmdb_id, kind, language) -> RecommendationPools` (TMDB only).
- `trending(kind)`, `curated(CuratedList, kind, page) -> ResultsPage` (30 min), `discover(kind, &DiscoverOptions) -> ResultsPage` (15 min), `genres(kind)`, `watch_providers(kind, region)` (24 h).
- People (`src/service.rs`, `src/types.rs`): `search_people(query, language, page)`, `popular_people(language, page)` and `fetch_person(tmdb_id, language)` (`Person`, `PersonPage`, `PersonSearchResult`, `PersonCredit`), 24 h.
- REST also serves People (`GET /api/v1/metadata/people?q=&page=`: popular or matching people, `known_for` cleared for restricted callers), a country's streaming services (`/regional/services?country=`) and the country sources: `GET /discover?category=home&source=in_cinemas|coming_soon|service-<id>&country=XX` (the source's own query and default sort, the browse filters on top; cinema sources are movies only). The country list itself is static in the SPA (`countries.ts`, Elixir's `Mydia.Metadata.Countries`), and the home country and services live in the accounts preferences (`discover_home_country`, `discover_streaming_services`).
- `regional_sources::{fetch, available_services}` (`src/regional_sources.rs`, `Metadata.People`/`RegionalSources` data over `discover`/`watch_providers`).
- `TitleMatch` (`src/title_match.rs`): the ported title search and scoring (`calculate_title_match_score`/`select_best_match`/`recover_provider_id_by_title`, `TitleMatch.do_recover_provider_id_by_title/3` — search with the item's year, retry without it when empty, accept a best score >= 0.5, over uncached `Metadata::search_uncached`). `jobs::recover_provider_id_by_title` persists the recovered id in its provider's column (`tvdb_id` for a TV show's TVDB match, `tmdb_id` otherwise) via `Library::apply_recovered_provider_id`, and is the fallback for `MetadataRefresh` (`Refresh.recover/3`), `EpisodeFetch` (`EpisodeSync.refresh_episodes_for_tv_show/2`), and `fetch_episodes_inline` (`Media.fetch_episodes_for_new_show/2`); `AiringEpisodeRefresh` uses `EpisodeSync.refresh_seasons/3`, which never recovers. `EpisodeSync.maybe_discover_tvdb_id/3` is ported as `jobs::maybe_discover_tvdb_id`: a TV show that resolves to TMDB, has no `tvdb_id` and no `metadata_source` searches TVDB by title and, on a confident match, persists the id and switches to TVDB.
- `test_connection()`, `language()`, `relay_url()`, `clear_cache()`.
- Ignore list (`src/ignores.rs`): `ignore(user, IgnoreKey)`, `unignore`, `ignored(user) -> HashSet<IgnoreKey>`; keys are `(media_type, Ref)` because TMDB numbers movies and shows separately.
- `image_url::{image_url, poster, backdrop, profile, still}`: TMDB image URLs.
- `remote_filter` (`Mydia.Media.RemoteFilter`/`RemoteSignals`, used by the plugin catalog search): `Metadata::filter_results(Vec<SearchResult>, &Restrictions) -> Vec<SearchResult>` keeps titles a restricted scope may see, classifying category from each hit's genres/origin/language and fetching certifications with only the rating resource appended (cached a day; failures a minute, fail closed under an age limit; `content_rating` set on kept hits). The discover REST routes still answer empty/404 for restricted principals and carry the existing `SIMPLIFIED(page:/discover)` markers.

Hooks it implements: `mydia_library::hooks::CuratedLists` on `Metadata` (TMDB trending and popular pages for the player GraphQL `trendingInLibrary`), and `mydia_library::scan::CandidateMatcher` (`MetadataCandidateMatcher` in `src/matcher/`, wrapping `BatchMatcher`, `MetadataMatcher`, and `FileIngest` decision rules), both registered in `provide` next to `Arc<Metadata>`. It depends on `library` only through `Library`'s public API and those hook traits; `library` never depends on it.

## Jobs and cron (`src/jobs.rs`, `src/content_rating.rs`)

- All 6 workers (`MetadataRefresh`, `MetadataBackfill`, `AiringEpisodeRefresh`, `ContentRatingFetch`, `ContentRatingAgeBackfill`, `EpisodeFetch`) on queue `media` and all 4 cron entries (`0 5 * * 0`, `15 5 * * *`, `30 0 * * *`, `30 6,12,18 * * *`) are registered via `Feature::workers` and `Feature::cron`.
- `MetadataFeature::after_start` enqueues `ContentRatingAgeBackfill` and `ContentRatingFetch` once per boot.
- `MetadataBackfill` is complete (`verified`). `MetadataRefresh` and `EpisodeFetch` recover a missing provider id by scored title search (`TitleMatch`/`Refresh.recover/3`) and run TVDB id discovery for TMDB-only shows (`EpisodeSync.refresh_episodes_for_tv_show/2`); `AiringEpisodeRefresh` never recovers a provider id (`EpisodeSync.refresh_seasons/3`). Remaining `SIMPLIFIED` markers: `MetadataRefresh` and `AiringEpisodeRefresh` do not rewrite `.nfo` sidecars or record episode-title-change activity (`NfoWriter` is not ported); `EpisodeFetch` skips season 0 and fails a partially fetched pass on every attempt.
  - `Library::apply_recovered_provider_id` (in `mydia-library`) persists a recovered/discovered provider id; Elixir's `TitleMatch` writes only `tvdb_id`, this port also stamps `metadata_source = tvdb` so the switch is recorded on the show.

## REST (`src/api.rs`)

All routes take `CurrentUser`. `GET /discover` (`type`, `category`, `q`, `page`, `genre`, `language`, `year_from`, `year_to`, `rating`, `sort`, parsed leniently like `DiscoverLive.UrlParams`; `category=home` is `:home`, any filter makes it TMDB discover unless it is `home`, `q` makes it a search) returns `DiscoverPage` with each title's `library_item_id` and `ignored`. A regional `source`+`country` only applies on the home tab (`category=home`): the source's own query and default sort, with the browse filters on top, and its release window narrowed by the user's year range (`max` for gte, `min` for lte, as `build_discover_opts/1`). `GET /genres`, `GET /details/{ref}`, `GET`/`POST /ignores`, `DELETE /ignores/{media_type}/{ref}`. A principal with content restrictions gets empty results (and 404 on details): the discover REST port fails closed (the `RemoteFilter` semantics live in `Metadata::filter_results` for plugin catalog search, not wired into discover yet).

## SPA

`web/src/features/metadata`: `/discover` (`DiscoverPage.tsx`, URL search in `discoverParams.ts`), in the sidebar after Home.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`.

## Tests and ledger

- No test reaches the network. `tests/common/mod.rs` runs `FakeRelay` on loopback, serving the recorded TMDB/TVDB answers in `tests/fixtures/relay/<path>.json` (`<path>@page<N>.json` for page N > 1, 404 otherwise), recording each request and able to fail a path or replace a path's answer (`answer`/`clear_answer`). The e2e suite runs the same fixtures through `web/e2e/fake-relay.mjs` and points `METADATA_RELAY_URL` at it.
- `tests/relay.rs` (the client: requests, parsing, caching, TVDB transform, the `CuratedLists` hook), `tests/api.rs` (REST, on every backend for the main case), `tests/ignores.rs`, `tests/entities.rs`, `tests/jobs.rs` (all 6 workers, 4 crons, boot enqueues, TVDB id discovery on `MetadataRefresh`/`EpisodeFetch`, scored title recovery and retry without year), `tests/matcher.rs` (`BatchMatcher`, `MetadataMatcher`, `FileIngest` decisions, `CandidateMatcher` seam), `tests/remote_filter.rs` (`RemoteFilter`/`RemoteSignals` category/age filtering, signal lookups, caching and fail-closed behavior over the fake relay); `cargo nextest run -p mydia-metadata` (Postgres when `MYDIA_TEST_POSTGRES_URL` is set). `web/src/features/metadata/DiscoverPage.test.tsx` and `web/e2e/discover.spec.ts` cover the page.
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

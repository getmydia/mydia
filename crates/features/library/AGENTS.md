# library

Feature slice `library` (package `mydia-library`), mounted at `/api/v1/library`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `import_candidates`, `library`, `library_search`, `media`, `storage`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `episodes`, `import_candidates`, `import_runs`, `media_file_episodes`, `media_files`, `media_items`, `media_segments`, `storage_backends`.

## Public API

`LibraryFeature` implements `mydia_http::Feature`: routes under `/api/v1/library` (`src/api.rs`) and settings. `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2). This slice depends on no other slice; `downloads` depends on it.

- `Library` (`src/service.rs`; `Library::new(db, clock)`, cheap to clone, built per request; `.with_download_activity(Arc<dyn DownloadActivity>)`) and `LibraryError` (thiserror, `Classify`; `Db`, `DownloadActivity` → internal):
  - `files_reachable_under(library_path_id, new_root, sample) -> (checked, found)`: up to `sample` `media_files` of the library with a `relative_path`, each checked with `tokio::fs::metadata(new_root/relative_path)` (a leading `/` is ignored, like Elixir's `Path.join/2`). Used by `settings` when a library path changes.
  - `storage_backend_exists(name)`: whether a `storage_backends` row has this name.
  - `listing(&Principal, ListingQuery) -> ListingPage` and `counts(&Principal) -> LibraryCounts` (`src/listing/`), below.
- `hooks::DownloadActivity` (`#[async_trait]`): `active(item_ids) -> ActiveDownloads { items, episodes }` (`completed_at` and `error_message` NULL; `episodes` is every active episode, not narrowed to the asked items) and `in_flight_episodes(episode_ids)` (Elixir `Downloads.Queries.in_flight/1`, for the calendar). `downloads` provides it in `Services` as `Arc<dyn DownloadActivity>`; the handlers look it up per request, and without one nothing is downloading.
- `scope` (Elixir `Media.Restrictions`): `condition(p)` / `condition_on(p, &table)` (a `Condition` on `media_items` columns, `None` for admins and unrestricted principals), `restrict(select, p)`, and `restrict_episodes(select, p)` (inner join on the show aliased `restricted_show`). `category IN allowed` (NULL category hidden) AND `content_rating_age IS NOT NULL AND <= max`. Every query that lists or counts media must go through it so counts match listings.

## Listing (`src/listing/`, port of `library_listing.ex`, `availability_status.ex`, `sort_title.ex`)

- SQL (`query.rs`): type, restrictions, `monitored`, and the library filter (items with a version file, `trashed_at IS NULL AND extra_kind IS NULL`, in the library directly or through `media_file_episodes`, plus items with no version file whose `library_path_id` is it). Aggregates are scoped to the filtered ids with a subquery, never a bound id list; `added_at` chunks ids by 500. File counts: own files grouped by resolution; episode files summed once per `(episode, file)` link. Series counts and air dates are computed in memory against `p.today(clock.now())` (Elixir uses the server's UTC date here; the brief chose the user's zone).
- Memory, in Elixir's order: quality (by height, `resolution_pixels`), progress (status state), search (case-insensitive over title, original title, year, then `metadata.overview` as a second group; `description_match_start` is its first index), sort (each group separately), then `offset`/`limit` (1..=1000, default 50). Non-title sorts pre-sort by title so ties are stable across pages (Elixir's tie order is the DB scan order).
- Sorts (`sort.rs`): the 16 Elixir keys. Title key `(# group first, sort_title, fold, id)`; `fold` = NFD, `\p{Mn}` dropped, lowercase, then ø æ œ ß ł đ þ ð folded; `sort_title` drops one leading `the|a|an` + ASCII whitespace unless nothing is left. Year nil = 0; rating `metadata.vote_average` or 0; size: fileless (size 0) last both ways, then size, title key; last aired nil = 1970-01-01, next aired nil = 2999-12-31; episode count = all episodes, nil last; added = content arrival (`RecentlyAdded` slots) or `inserted_at`. `letter_offsets` only for title sorts with a blank `q`.
- Status (`status.rs`): movie: files > downloading (hook) > upcoming (release date after today) > missing. Show: over monitored episodes when any, else all; downloaded (expected > 0 and all expected on disk) > downloading > upcoming (episodes but none expected) > partial > missing; `monitored` = show monitored and (no episodes or some monitored). `episode_count` is that scope's `{downloaded, expected}`.
- REST (`api.rs`, `CurrentUser`): `GET /items` (`type` required; `q`, `library`, `progress`, `monitored`, `quality`, `sort`, `offset`, `limit`; unrecognised filter values fall back to defaults like Elixir's `ListingParams`), `GET /counts`.
- Settings (`src/settings.rs`, returned by `settings()`): `const` defs for `media.movies_path`, `media.tv_path`, `media.minimum_availability` (`announced in_cinemas released`, default `released`), `library.auto_repair_enabled` (true) and `library.auto_repair_threshold` (10); the `library.*` rows are stored with category `general`, since Elixir's `ConfigSetting` category enum has no `library`. Defaults and labels are Elixir's; read values with `Config::typed(&def)`.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.

## Tests and ledger

- `tests/library.rs`: the `Library` service on both backends.
- `tests/listing.rs` (fixtures in `tests/common/mod.rs`, raw SQL in Elixir encodings): listing filters, search, sorts, status, restrictions and counts on both backends. The REST routes with sign-in and the real `downloads` hook are tested in `crates/server/tests/library_api.rs`.
- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-library`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

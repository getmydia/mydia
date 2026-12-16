# collections

Feature slice `collections` (package `mydia-collections`), mounted at `/api/v1/collections`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `collections`, `smart_space`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `collection_items`, `collections`, `smart_space_keeps`, `smart_space_overrides`.

## Public API

`CollectionsFeature` implements `mydia_http::Feature`: no routes yet; `provide` registers the library hooks `FavoriteState` and `SearchExtras` in `Services`. `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2). Depends on `library` only (visibility and posters go through its public API).

- `Collections` (`src/service.rs`, `src/favorites.rs`; `Collections::new(db, clock, library)` or `from_state(&AppState)`, cheap to clone) and `CollectionsError` (`Db`, `Library`, `NotFound` "Collection not found", `ItemNotFound` "Media item not found", `SmartNotAvailable` "Smart collections are not available yet"):
  - `favorites(p, first, after)`: the viewer's visible favorites by `position`; `after` is the number of items to skip (an offset, not a cursor). Reading never creates the `Favorites` collection (Elixir's `is_favorite?`/`list_user_favorites` do; no observable difference).
  - `toggle_favorite(p, media_item_id) -> bool` (the new state): a hidden or unknown item is `ItemNotFound`; the first toggle creates the user's `Favorites` row (`is_system`, `manual`, `private`, `position` 0) and items are appended at `max(position) + 1`, all in one `write_txn`. `favorited(p, ids)` backs the hook (hidden items never report).
  - `list(p)` / `list_first(p, n)`: own + `shared` collections without system ones, `position` then name; `get(p, id)`: own or shared (system included); `items(p, id, first, after)`: visible members by position; smart collections fail with `SmartNotAvailable`, others' private ones with `NotFound`.
  - `CollectionView.item_count` counts visible items, so it equals what `items` returns for a restricted viewer. A smart collection has `item_count` 0 and no posters until its rules are ported (Phase 3); only `collectionItems` fails.
- GraphQL (`src/graphql.rs`, all `RequireAuth`): `favorites(first = 50, after, types, category, sort)` (filter and sort the whole list, then offset-paginate, via `mydia_library::graphql::{arrange, rail_items}`), `collections(first = 50)`, `collection(id)`, `collectionItems(collectionId, first = 50)`, `toggleFavorite(mediaItemId)`, and the `Collection` and `ToggleFavoriteResult` types. `posterPaths` are `ImageUrl.poster_url` (w500) of the first four visible items' effective posters. An id that is not a UUID is "Collection not found" / "Media item not found".
- Hooks (`src/hooks_impl.rs`): `FavoriteState::is_favorite` and `SearchExtras::collections` (own + shared collections whose name holds every token, rank tiers 100/75/50/25 on `name`, then name; subtitle `"<n> items"`/`"1 item"`; poster is the first visible item's).

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.

## Tests and ledger

- `tests/favorites.rs`: toggling, favorites order, filters, sorts and cursors, visibility, smart collections, restricted viewers, the hooks, and the SDL of the slice's types against `parity/graphql/schema.graphql`, on both backends. Fixtures are raw SQL in Elixir's encodings.
- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-collections`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.
- Ledger status: favorites, `toggleFavorite`, `collections`, `collection` and the `collections` and `collection_items` tables are `verified`; `collectionItems` is `wip` (a smart collection fails with `Smart collections are not available yet`) and the smart-space tables and pages are Phase 3.

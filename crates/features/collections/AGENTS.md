# collections

Feature slice `collections` (package `mydia-collections`), mounted at `/api/v1/collections`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `collections`, `smart_space`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `collection_items`, `collections`, `smart_space_keeps`, `smart_space_overrides`.

## Public API

`CollectionsFeature` implements `mydia_http::Feature`: REST under `/api/v1/collections` (`src/api.rs`, `src/smart_space_api.rs`), the `smart_space.*` settings (`src/settings.rs`), and `provide` registers the library hooks `FavoriteState`, `SearchExtras` and `SectionExclusions` in `Services`. `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2). Depends on `library` (visibility, posters, the item predicate API, shows/episodes/files) and, for Smart Space's inputs only, on `streaming` (`Playback::episode_watches`), `downloads` (`DownloadsActivity::occupied`), `accounts` (`Accounts::list_users` for usernames) and `system` (`System::last_event_at`).

- `Collections` (`src/service.rs`, `src/favorites.rs`, `src/manage.rs`, `src/sections.rs`; `Collections::new(db, clock, library)` or `from_state(&AppState)`, cheap to clone) and `CollectionsError` (`Db`, `Library`, `NotFound`, `ItemNotFound`, `Unauthorized`/`SystemCollection` (403), `SmartCollection`, `NotSmart`, `UnknownPreset`, `MissingItems`, `Validation(Vec<(field, msg)>)` (Ecto's order; the message is the first), `InvalidRules`, `InvalidTarget` "Could not keep that.", `Upstream`):
  - Favorites: `favorites(p, first, after)` (offset, not a cursor), `toggle_favorite(p, id) -> bool` (creates the system `Favorites` row on first use), `favorited(p, ids)`.
  - Reads: `list(p)`/`list_first(p, n)` (own + shared, no system ones), `list_filtered(p, ListFilter)` (the `/collections` page: type, visibility, name search, system included), `get(p, id)`, `items(p, id, first, after)` (manual: visible members by position; smart: the rules' matches with `first` replacing the rules' `limit`), `collections_for_item`, `names`.
  - Writes (`src/manage.rs`, port of `Collection.changeset/2` and `Collections.*`): `create`, `update`, `delete`, `add_preset`, `add_items` (skips present ones, unknown id → `MissingItems`), `remove_item`, `reorder`. Only the owner writes; a non-admin creating a shared collection is `Unauthorized`.
  - Smart rules (`src/rules.rs`, `SmartRules`): `validate`/`validate_text` give Elixir's messages in its order; `compile(rules, now)` turns rules into a `mydia_library::filter::ItemQuery` (predicate, sort, limit). Unusable rules list nothing and count 0 (`smart_ids`, `smart_count`), as Elixir's rescue does. `count` is capped by the rules' `limit`. `src/rules_form.rs` is the editor's form → JSON (`SmartRulesParams.build_json`), `src/fields.rs` the field/operator vocabulary and value options (`SmartRulesFields`), `src/presets.rs` the preset gallery and section presets, `src/inspect.rs` Elixir's `inspect`/`to_string` for messages.
  - Sections (`src/sections.rs`, `Collections.Sections`): pinned smart collections of their owner. `sections(p)` (with counts not capped by `limit`), `pin`, `unpin`, `update_section`, `add_section_preset` (returns the pinned section of that name if any), `section(p, id)`, `section_listing(p, id, ListingQuery)` (the library listing over the section's rules, never excluding claims), `exclusive_eligible`, `claims(p)`. An exclusive section claims its categories (a single `category in` condition) or its rules (only when every condition is `supported_condition`); the `SectionExclusions` hook (`sections::Exclusions`) hands these to `library`, which drops them from `/movies`, `/tv` and the counts for that user.
- Smart Space (`src/smart_space/`): `evaluator`/`inputs` are the pure port of `SmartSpace.Evaluator`; `SmartSpace` (`service.rs`, `from_state`) loads inputs (`Loader.load/1`), `upcoming(within_days, media_item_id)`, `effective_rule`, `last_run_at`, `rule_enabled`, keeps (`keep` idempotent, `unkeep`, `unkeep_id`, `list_keeps`) and overrides (`get_override`, `list_overrides`, `put_override` with `Override.changeset/2`'s checks; `inherit` deletes). `run/1` (trashing) is not ported: it needs the library trash and the jobs kernel (the `SmartSpaceCleanup` job and cron stay `todo`).
- REST: collections CRUD, items, order, pin, presets, `rules/fields`, `rules/preview`, `sections`, `sections/presets`, `sections/{id}` (+ `/items`), `for-item/{id}`; `smart-space` (admin), `smart-space/keeps` (editors), `smart-space/shows/{id}` (+ `/override`, editors). Handlers are thin; a malformed id is 404.
- GraphQL (`src/graphql.rs`, all `RequireAuth`): `favorites`, `collections`, `collection`, `collectionItems` (smart collections list their rules' matches), `toggleFavorite`, and the `Collection` and `ToggleFavoriteResult` types. `itemCount` and `posterPaths` of a smart collection come from its rules.
- Hooks (`src/hooks_impl.rs`, `src/sections.rs`): `FavoriteState::is_favorite`, `SearchExtras::collections`, `SectionExclusions::claims`.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.

## Tests and ledger

- `tests/favorites.rs`: favorites, collection reads, smart `collectionItems`, the hooks and the SDL; `tests/smart_rules.rs`, `tests/manage.rs`, `tests/sections.rs`, `tests/presets.rs`, `tests/fields.rs`: ports of Elixir's collections tests; `tests/smart_space_evaluator.rs`: the evaluator; `tests/entities.rs`: entities on both backends. REST and the section exclusion through the full app are in `crates/server/tests/collections_api.rs`. Database tests run on SQLite and on Postgres when `MYDIA_TEST_POSTGRES_URL` is set.
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

# settings

Feature slice `settings` (package `mydia-settings`), mounted at `/api/v1/settings`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `config`, `locale`, `settings`, `time_display`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `config_settings`, `library_paths`.

## Public API

`SettingsFeature` implements `mydia_http::Feature`: `routes()`/`openapi()` are the REST API below, `legacy_routes()`/`legacy_openapi()` the Elixir `/api/v1/config` API, `browser_routes()` the `/admin/config` redirects, `settings()` returns `ui.default_locale` (`src/settings.rs`). `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2).

- `library_path_exists(&Db, Uuid) -> Result<bool, SettingsError>`: whether a `library_paths` row has this id (used by `accounts` to check preference references).
- `LOCALES` (`en es pt_BR sr cnr`) and `DEFAULT_LOCALE` (the `ui.default_locale` def: Select of `LOCALES`, `DEFAULT_UI_LANGUAGE`, default `"en"`, stored category `ui`). `accounts` re-exports `LOCALES` and reads `DEFAULT_LOCALE` for `/bootstrap`.
- `SettingsError` (thiserror, implements `Classify`): `UnknownKey` (`"<key>: unknown configuration key"`), `ReadOnly` and `EnvControlled` (both `"<key>: set via the <ENV> environment variable, not the database"`), `InvalidValue` (Elixir `Schema.Paths` wording, e.g. `server.port: "abc" is not a valid :integer`) are `Invalid`; `NoOverride`, `InvalidRowNotFound` are `NotFound`; `Reload` (the row was written but `ConfigHandle::reload` failed, e.g. an unreadable YAML file; unusable rows no longer fail it) is `Internal`; `Db`.
- `Settings` (`src/general.rs`; `Settings::new(db, config, registry, events, clock)` or `from_state(&AppState)`, cheap to clone) over the server's `SettingsRegistry`:
  - `upsert(key, raw, actor) -> Resolved`: refuses unregistered, read-only (`editable: false`) and env-controlled keys (`Source::Env`, except `db_over_env` defs), validates with `parse_value` (blank clears a setting without a default; a String keeps it), is a no-op when the parsed value equals the resolved one (except a `db_over_env` key without a stored row: saving pins it, as Elixir), else writes the row (`INSERT ... ON CONFLICT (key)`, category from the def, `updated_by_id` the actor), reloads and publishes `ConfigReloaded { key }` (topic `settings.config_reloaded`, audience `MinRole(Admin)`).
  - `put_legacy(key, raw, description, category_for_new, actor) -> (created, StoredRow)`: the same checks, always writes, keeps the description when `None`.
  - `delete_override(key) -> Resolved` (the value after the reload): `NoOverride` for an unregistered key or no row, `EnvControlled` when a variable sets it.
  - `invalid_rows()`: rows of registered keys whose value fails validation, or of read-only keys. Unregistered rows (Elixir settings later phases port, e.g. `vpn.*`) are never listed, changed or deleted, and still reach `Config::overlay_rows`. `delete_invalid(id)` deletes only a listed row.
  - `rows()`, `row(key)` (`StoredRow`), `def(key)`, `resolve(def)` (`Config::resolve_def`), `env_controlled(def)`.

## HTTP

- REST under `/api/v1/settings`, all `AdminUser` (`src/api.rs`): `GET /general` -> `{categories: [{name, rows: [{key, label, kind, options?, value, source, editable, secret, placeholder?}]}], invalid: [{id, key, reason}]}`. Headings are Elixir's English names by key section (Server, Database, Authentication, Media, Downloads, Streaming, Crash Reporting, Feedback, Updates (`update_check`), Library, Language (`ui`)), sorted by name as Elixir's map renders them; rows in registration order. `editable` is `def.editable && (db_over_env || source != Env)`; a set secret value is `"••••••••"`. `PUT /general/{key} {value}` returns the row; `DELETE /invalid/{id}` 204.
- Legacy (`src/config_api.rs`, ports `ConfigController` with its exact bodies): `GET /api/v1/config` (registered keys with a value, sorted; `category`/`description`/`updated_at` from the row or null), `GET /api/v1/config/{key}` (always 200; `default_value` from the def; `category` by Elixir `determine_category/1`), `PUT /api/v1/config/{key} {value, description?}` (422 `can't be blank`/`is invalid`, 403 Elixir message when env-controlled, 422 `{"key": ["is not a known configuration key"]}` for unregistered or read-only keys, 422 `{"value": [reason]}`; a new row's category is `determine_category/1`), `DELETE /api/v1/config/{key}` (403 when env-controlled, 404 `No database override exists for this setting`, else `new_value` after the reload: a deliberate fix of Elixir's stale value), `POST /api/v1/config/test-connection` (501). `source` can be `yaml` (Elixir never reported it). `cardigann.engine` and `remote_access.relay_urls` are unregistered, so their special cases are not ported.
- Browser (`src/browser.rs`): `GET /admin/config?tab=` 301 by Elixir's tab map (else `/admin/quality`); `GET /admin/config/{*slug}` 301 to `/admin/<slug>` for the inventory's admin pages, else 404. Anonymous is 302 `/auth/login`; a non-admin 403.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.

## Tests and ledger

- `tests/library_paths.rs`: `library_path_exists` on both backends.
- The HTTP behaviour (general settings, legacy config API, redirects, boot with an unusable row) is tested in `crates/server/tests/settings_api.rs` on the full app, since it needs `accounts` and every slice's defs; this crate keeps no dev-dependency on other slices.
- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-settings`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

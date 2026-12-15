# AGENTS.md

mydia-rs is a Rust port of the Elixir [mydia](../mydia) media server: one binary (`mydia`), a SeaORM data layer that runs on SQLite or Postgres against the same schema Elixir uses, a REST/OpenAPI API for a TypeScript SPA, and a player GraphQL API. See the [design spec](docs/superpowers/specs/2026-12-14-mydia-rs-port-design.md) for goals, decisions and phases.

## Directory map

```
crates/
  kernel/      core, db, jobs, events, http, config, net (shared infrastructure)
  features/    one crate per feature slice
  shared/      crates copied from mydia/native
  server/      the binary: registers features, embeds the SPA, CLI
web/           TypeScript SPA (src/features/<feature> mirrors crates/features)
parity/        inventory generator, reports
docs/          roadmap (docs/plan) and design specs (docs/superpowers/specs)
```

`Cargo.toml` lists workspace `members` explicitly (no globs). A new crate must be added to `members`.

## Slice rules (spec section 3.2)

A slice is one crate under `crates/features/` owning one product area end to end: domain logic and service API, its SeaORM entities and queries, post-baseline migrations, REST routes and OpenAPI paths, player GraphQL types, job workers and cron, events, settings keys, tests, `PARITY.toml`, and its own `AGENTS.md`. Each exposes one value implementing the kernel `Feature` trait.

1. Slices depend on kernel crates freely.
2. A slice uses another slice only through its public service API, never its entities or tables. The dependency graph has no cycles.
3. Cross-slice reactions go through events where possible.
4. Slices are coarse, roughly one per Elixir context group. Avoid many thin slices.
5. API layers are thin: REST handlers and GraphQL resolvers call the service API and hold no business logic.

Activity log entries (Elixir's `events` table) are published as `mydia_events::activity::ActivityRecord` (topic `activity.record`, audience `Nobody`, so SSE never forwards them); the `system` slice stores them.

Every slice error enum implements `mydia_core::error::Classify`. Inject time through `mydia_core::clock::Clock`.

Settings: a slice declares each key it owns as a `const SettingDef` in `src/settings.rs` (`SettingDef::new(key, stored category, Elixir label, kind).env(..).default(..)`, default copied from Elixir; add `.direct_lookup()` for a key in Elixir's `Schema.Paths` `@direct_keys`, which its runtime config never holds) and returns them from `settings()`; the kernel's `server.*`/`database.*` defs are `mydia_http::kernel_settings()`. Read a value per request with `config.current().typed(&DEF)` (env, database, YAML, kernel default, then the def default); write only through `mydia_settings::Settings`, which reloads the config. As in Elixir, a stored `config_settings` row that does not cast for its kernel section field is skipped with a warning (`Ignoring unusable config_settings row`, logged once per loaded config); an invalid environment value still fails.

Array columns (`TextArray`) need the entity's `before_save` re-encode hook; bulk writes and filters on array columns go through a `mydia-db` dialect helper (to be added with the first consumer).

Every `utoipa::path` sets an explicit, globally unique `operation_id` named `<slice>_<verb>_<noun>` (e.g. `accounts_get_me`, `settings_legacy_show`; kernel routes use `http_`). Generated TS types key operations by this id, so a duplicate silently mixes up slices; `every_operation_has_a_unique_operation_id` (crates/server/tests) enforces it.

## Kernel HTTP (`crates/kernel/http`)

- Auth extractors (`mydia_http::auth`): `MaybeUser`, `CurrentUser` (401 when anonymous), `AtLeast<R>` with the aliases `EditorUser` (user or admin) and `AdminUser` (403 when below). They resolve the caller once per request through the `Authenticator` that `accounts` provides: the `mydia_session` cookie, then `Authorization: Bearer`, then the API key (`x-api-key`, then `?api_key=`); only the winning credential is checked, and an invalid cookie or bearer is a 401, never anonymous. Rejections use Elixir's `{"error", "message"}` bodies. `AuthFailure::Internal` renders a 500 in the `ApiError` shape: a database error while resolving a cookie, bearer, API key or calendar feed token is logged and returns it (Elixir raises), never anonymous. A handler that changes state for a signed-in user must take one of these extractors.
- CSRF: a cookie-authenticated request with a method other than GET, HEAD or OPTIONS needs `x-mydia-csrf: 1` (`CSRF_HEADER`), checked in the extractors; otherwise 403 `Missing CSRF header`. Bearer and API-key requests are exempt; the generated SPA client always sends it. Form routes outside `/api` (`POST /auth/local/login`, `POST /auth/login/totp`) take no auth extractor and use a login-CSRF guard on `Sec-Fetch-Site`/`Origin`/`Referer` instead.
- Origins: `public_origin(&ServerConfig)` for links the server hands out (feed URLs); `request_origin(uri, headers)` for links that must work for whoever asked (as Elixir after `Plug.RewriteOn`); `ClientIp` is the socket peer (no `X-Forwarded-For`).
- Services and hooks: `Feature::provide` registers trait objects in `Services` (`services.insert::<dyn Trait>(Arc)`), and handlers look them up from `AppState.services`. A slice that must call "up" the dependency graph does it through a trait defined by the lower slice or the kernel: `mydia_http::auth::Authenticator` (accounts), `mydia_library::hooks::DownloadActivity` (downloads, for the listing's Downloading status). `start` spawns background tasks; `after_start` runs boot work that must finish before listening; `stop` (awaited in reverse order once serving ends) is shutdown work such as storing buffered rows. An event type published in bursts larger than the bus capacity sets `Event::MIN_CAPACITY`.
- Events and SSE: slices publish typed events on `EventBus` (`Event::TOPIC`, `Event::audience()`); `GET /api/v1/events?topics=a,b` streams them as Server-Sent Events to signed-in users the audience admits (`Everyone`, `MinRole`, `UserOrMinRole`, `Nobody`), with a resync event after lag. Topics so far: `accounts.restrictions_changed`, `library.item_updated`, `settings.config_reloaded`, `settings.library_paths_changed`, `activity.created`; `activity.record` is `Nobody`. The SPA refreshes queries with `registerEventInvalidations(topic, queryKeys)`.

## Tests

```
cargo nextest run --workspace                      # all tests
cargo nextest run -p mydia-core                    # one crate
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

Database tests run on SQLite always, and on Postgres when `MYDIA_TEST_POSTGRES_URL` is set. CI sets it and sets `MYDIA_REQUIRE_POSTGRES=1`, which makes a missing URL a failure.

## SPA (`web/`)

React + TypeScript (Vite), TanStack Router and Query, Tailwind 4 + daisyUI 5. `pnpm -C web build` writes `web/dist`, which the `mydia` binary embeds; debug builds fall back to a placeholder, release builds require the real dist.

- Feature folders mirror slices: `web/src/features/<slice>/` with its pages, tests and a `routes.tsx` registered in `web/src/router.tsx`.
- Call the API only through the generated `api` client (`web/src/api/client.ts`, openapi-fetch) inside TanStack Query hooks. No hand-written `fetch`, no hand-written response types.
- After changing a Rust handler or its OpenAPI schema, run `pnpm -C web gen:api` and commit `web/src/api/schema.d.ts` (CI fails if it is stale).
- Translations: `t()`/`nt()`/`useT()` from `web/src/i18n` take the English Elixir msgid. Regenerate `web/src/i18n/locales/*.json` with `pnpm -C web i18n:import <path-to-mydia> <commit>` (or `node scripts/import-gettext.mjs <repo> <commit>`) and commit the JSON.
  Entries with an Elixir `msgctxt` are stored under `<msgctxt>\u0004<msgid>`; SPA pages must call `pt(context, msgid)` / `npt(context, singular, plural, n)` with that exact msgctxt for those msgids (plain `t` returns the context-free entry or the msgid). On a default.po/errors.po key conflict the importer keeps default.po and warns. Locale resolution matches a bare language tag (`pt`, `pt-PT`) to the first supported locale of that language (`pt_BR`).
- Shell and auth (`web/src/app`): pages needing a signed-in user are children of the `authed` layout route in `router.tsx` (guarded by `requireAuth()`); `/admin/*` routes add `beforeLoad: requireAuth("admin")`. Use `useMe()` for the user (`signedIn()` drops every cached query but `bootstrap`, so a new sign-in never shows the last user's data), `RequireRole` to hide UI by role, `registerEventInvalidations(topic, queryKeys)` to refresh queries on live events, `useEventPayload(topic, fn)` to act on a live event's payload (e.g. the activity feed's live insert), and `posterUrl`/`backdropUrl`/`stillUrl`/`profileUrl` (`app/media.ts`) for images. Component tests render the whole app with `renderApp(path)` and stub the API with `stubApi({...})` from `web/src/test/app.tsx`.
- Checks: `pnpm -C web test` (Vitest), `pnpm -C web build`, `pnpm -C web e2e` (Playwright; starts `mydia` on a temp SQLite DB and serves the built dist, so build first). On hosts where the downloaded Chromium cannot run (NixOS), set `MYDIA_E2E_CHROMIUM` to a working executable.
- e2e projects run `setup` (creates the admin) → `seed` (`e2e/seed.ts` loads `e2e/fixtures/library.sql`, Elixir encodings, into the server's SQLite file `MYDIA_E2E_DB` with `node:sqlite`, Node ≥ 22.5) → `app`.

## Parity evidence

A ledger entry marked `verified` lists evidence tests, and `parity check --junit <file>` (repeatable; reports are merged, worst outcome wins) requires each to have passed. An evidence string is `<classname>::<name>` exactly as the JUnit reporter writes it:

- Rust (nextest): `mydia-indexers::api::lists_indexers` (binary id, then test path).
- Playwright e2e (`web/test-results/junit.xml`): `<spec file>::<test title>`, e.g. `smoke.spec.ts::app_loads_and_reports_health`. Titles are snake_case and unique per spec file. Spec files in subfolders of `web/e2e/` would appear with their relative path as classname. Playwright projects (`setup`, which creates the first admin, `seed`, which loads `e2e/fixtures/library.sql`, then `app`, signed in as the admin via `e2e/.auth/admin.json`) do not change the format: the project name only appears as the suite's `hostname`, so a spec must run in one project only.

CI runs `check --junit junit.xml --junit e2e/junit.xml`. Locally: `cargo run -p mydia-parity -- check --junit target/nextest/ci/junit.xml --junit web/test-results/junit.xml` after `cargo nextest run --workspace --profile ci` and `pnpm -C web e2e`.

An entry is `verified` when its surface works as in Elixir apart from parts owned by slices of later phases, which its `notes` name with their phase; deliberate deviations are named in `notes` too. A surface missing anything inside its own phase's scope stays `ported`, with `notes` listing what is missing.

## Differential replay

`scripts/replay.sh <elixir-db-copy> <port-left> <port-right>` runs Elixir mydia and `mydia serve` on two copies of one database (a SQLite file or a `postgres://` URL) and replays `parity/replay/v1.toml` against both with `parity replay`; `scripts/replay.sh --init <dest>` builds a seeded install to replay against. The script header lists its environment (`MYDIA_ELIXIR`, `MYDIA_ELIXIR_PATH`, ...). Every `ignore` or `sort_arrays_by` in a request file names the deviation it covers.

# plugins

Feature slice `plugins` (package `mydia-plugins`), mounted at `/api/v1/plugins` with browser routes at `/plugins/{slug}/app`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `integrations`, `plugins`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `plugin_account_links`, `plugin_configs`, `plugin_instances`, `plugin_kv`, `plugin_logs`, `plugin_pending_writes`, `plugin_shelf_dismissals`, `plugin_shelf_items`, `plugin_shelves`, `plugin_sources`, `plugin_write_grants`, `plugin_write_journal`, `user_integrations`.

## Module map

- `manifest`, `capabilities`, `event_selection`, `plugin`, `runtime_config`, `settings`: manifest parsing/validation (events catalog, exact-host `net:http`, data namespaces, write surfaces, pages, shelves, settings schema, event field, connection, schedule), effective grants, per-instance event selection, `plugins.*` settings and `PLUGIN_*`/YAML declarations.
- `service`: lifecycle (`install_entry`/`install_sideload`/`approve`/`revoke`/`remove`/`set_enabled`/`update_settings`/`put_ceilings`), declared-setting/instance/source sync, bundled reconciliation, registry activation/deactivation, artifact resolution, event/schedule/setup/health/fill-shelf invocations, dispatcher subscriber and update detection.
- `configs`, `instances`, `sources`, `kv`, `logs`, `grants`, `journal`, `account_links`, `connections`, `device_flow`, `endpoints`, `setup`, `page`, `shelves`, `host_functions`: DB-backed services and host-function dispatch.
- `net_gate`, `signature`, `index`: SSRF gate (exact allowlist/approved endpoints, DNS validation and per-request resolver pinning, redirects disabled, response caps, audit records), minisign verification (legacy + prehashed, real fixture tests), signed catalog/package fetch and integrity.
- `runtime` + `registry`: `GuestRuntime` engine seam, single-flight locks, host/guest invocation log markers; `wasm_runtime::WasmtimeRuntime` is the default engine (dynamic wasmtime component host, contract 1.0-1.8 via semver matching, fresh store per invocation, `StoreLimits` memory cap, epoch/async timeout, locked-down WASI preview 2, per-plugin `pool_size` semaphore, dynamic host-function adapters into `PluginsService`).
- `hooks`: `PlatformHooks` seam (`DefaultHooks` uses Accounts/Library/Collections/Requests/Metadata/Streaming/Downloads public APIs; default methods return safe empty/unsupported values for extension and test doubles).
- `jobs`: `PluginScheduler`, `PluginUpdateCheck`, `PluginLogCleanup`, `ShelfFill`, `Notifier.Delivery` workers and cron entries.
- `api`, `page_api`, `frame_token`: REST handlers and `/plugins/{slug}/app` transport (`GET`/`POST`/`OPTIONS`, trailing path, frame-token auth, CSP/CORS hardening, raw body pass-through).

## Feature wiring

- `PluginsFeature` implements `mydia_http::Feature`: settings defs, `/api/v1/plugins` routes, OpenAPI, browser routes, `provide` (inserts `Arc<PluginsService>`), `start`/`stop` dispatcher, `after_start` boot sync/activation, workers and cron.
- `ConfiguredPluginsFeature::new(runtime)` (optionally `.with_hooks`) lets tests/future engine wiring inject a `GuestRuntime`/`PlatformHooks` while keeping the same routes and wiring.
- Other slices must use `PluginsService`/public helpers or provided hooks, never this slice's entities (spec §3.2 rule 2).

## SPA (`web/src/features/plugins`)

- Routes (registered in `web/src/router.tsx` via `pluginsRoutes`): `/admin/plugins` (`requireAuth("admin")`), `/integrations` and `/plugins/$slug` and `/plugins/$slug/activity` (any signed-in user). Sidebar: Admin → Plugins, account menu → Integrations, and enabled plugin pages from `GET /api/v1/plugins/pages` after Calendar (their manifest icon when it is one the SPA ships).
- `api.ts`: generated `api` client calls and query keys, plus runtime parsers for the endpoints the schema types `unknown` (source preview, device-code start/poll, page session, install/sideload activation).
- `presentation.ts` + `CapabilitySummary.tsx`: the `AdminPluginsLive.CapabilitySummary` port (host-owned grouped capability lines, `new` markers for re-approval, settings host-grant lines, `also` footer), origin/plugin-status/shelf-failure/remove-confirm labels, page-write surface labels, log/journal formatting and labels.
- `AdminPluginsPage.tsx`: installed rows (provenance, status, re-approval, shelf failures, instances, description clamp, network hosts), store browse modal with catalog states, approval modal from a catalog item or installed config (publisher/replaces warnings), enable/disable, approve/re-approve, settings modal (`visible_when`, events chips, write-only secrets, role ceilings), detail modal, logs modal (activity-log level/query filters and test-event trigger), remove confirmation, `SourcesCard` (preview/trust-and-add/remove) and `SideloadModal`.
- `IntegrationsPage.tsx`: connectable plugins with host-run device flow (code/URL display, polling with `slow_down` backoff, expiry/denial errors), connect/reconnect/disconnect, admin-linked accounts, standing grants with revoke.
- `PluginPage.tsx`: `POST /{slug}/page-session`, sandboxed iframe at the returned `frame_url`, theme bridge (load plus `data-theme`/`data-color-scheme` changes), pending-write confirmation modal (`pending`/`confirm`/`deny`, posting `mydia` messages back to the frame, ignoring asks while a decision is pending), Activity link, unavailable/error states.
- `PluginActivityPage.tsx`: the user's journal grouped by batch newest first with per-entry and batch undo.
- SPA approximations (`SIMPLIFIED(page:/...)` comments and `PARITY.toml` notes): no update-available badge (no API for `plugin.update_available`); logs modal without the Network tab or live tail (no API for `plugin.http_request` rows, no log event topic); settings fields set through the environment are not disabled or dropped on save (`PluginConfig` lacks `DeclaredSettings` keys); Revoke lives in the detail modal and sideload in its own modal (Elixir has neither in the admin UI); linked accounts show the plugin slug (no instance name in `PluginAccountLinkView`); an unavailable plugin page renders a notice instead of redirecting home; no 45-minute frame-token re-mint (no API re-signs a token for an existing session).

## Settings and declarations

The slice registers `plugins.*` definitions (category `plugins`): `fuel_enabled` (false), `fuel_limit` (10000000000), `memory_limit_bytes` (67108864), `invocation_timeout_ms` (5000), `schedule_timeout_ms` (60000), `setup_timeout_ms` (30000), `pool_size` (4), `store_max_keys` (1000000), `store_max_bytes` (268435456), `page_timeout_ms` (120000), `page_http_timeout_ms` (90000), `index_url` (`https://plugins.mydia.dev/index.json`), `index_public_key` (none), `override_dir` (none, env `PLUGINS_OVERRIDE_DIR`). List-valued declarations read YAML `plugin_instances`, `plugin_settings`, `plugin_sources` and env `PLUGIN_<SLUG>_<N>_*`, `PLUGIN_<N>_SLUG`/`PLUGIN_<N>_SETTINGS`, `PLUGINS_SOURCE_<N>_URL`/`_PUBLIC_KEY`.

## Deliberate approximations

- `wasmtime` is the guest engine: `wasm_runtime.rs` links the 1.8 host-import interface dynamically (wasmtime semver matching serves older guests), reads the detected contract's versioned handler/page exports, enforces store memory limits, invocation timeouts and pool-size concurrency, and adapts WIT values to/from the existing `host_functions` JSON shapes. Tests run real checked-in SDK fixture components (`host_test_fixture`, `host_fns_fixture`, `page_fixture`, `host_v15_fixture`, `shelf_fixture_v17`) from `tests/fixtures/`.
- `SIMPLIFIED(plugins)`: a page write and its journal row are not one cross-slice DB transaction (other slices' service APIs do not accept our transaction); journal failure returns an error after the write executed.
- `SIMPLIFIED(plugins)`: page-session credential fingerprint uses the account's `updated_at`/auth flags (Accounts exposes no password-hash fingerprint); frame tokens are single-host signed and short-lived. `SIMPLIFIED(plugins)`: `data-list` pagination for `media_item`/`library_item`/`playback_progress`, `watch_history`, `media:add`, owned library item shelf exclusion (`owned_external_keys`), catalog metadata age filtering (`metadata_allowed`), and `CollectionView.updated_at` are hook seams whose default/current implementation is partial; `DefaultHooks` implements available public APIs. `SIMPLIFIED(plugins)`: `report_sync_run` fails visibly until media_servers exposes a public sync-run service hook.
- Bundled plugins scan `MYDIA_BUNDLED_PLUGINS_DIR` or `priv/plugins` when present; no bundled manifests ship in this repo yet.
- Declared instances include translated deprecated Plex `MEDIA_SERVER_<N>_*` / `media_servers:` entries (`legacy_source = "media_servers"`, plugin `plex`, appended after YAML/env `plugin_instances`, warning logged once per boot). `media_servers` entries of type `plex` are read through `mydia-media-servers::settings::declared_servers` and excluded from that slice's runtime servers.

## Tests and ledger

- Unit tests in modules (`manifest`, `capabilities`, `event_selection`, `plugin`, `runtime_config`, `settings`, `net_gate`, `signature`, `index`, `logs`, `device_flow`, `jobs`).
- `tests/entities.rs`: owned tables round-trip on SQLite and Postgres when `MYDIA_TEST_POSTGRES_URL` is set.
- `tests/platform.rs`: service tests with runtime/hook doubles — sideload lifecycle + grant recomputation, KV quotas/prefix sweeps, logs, grants/pending/journal undo, watch-state undo, shelves fill/verify/rate/stale, account links/credential redaction, declaration sync from YAML+env, update origin detection.
- `tests/wasm_runtime.rs`: real wasmtime component tests against the checked-in SDK fixtures (contracts 1.0, 1.2, 1.4, 1.5, 1.7): fresh-store isolation, sandbox/env denial, memory-limit refusal, traps vs guest errors, timeout, log/kv/schedule/host-error paths, page request identity/encoding, setup/health screens, shelf feedback echo.
- `tests/jobs.rs`: Oban worker execution-path tests — PluginLogCleanup age/invocation pruning, PluginScheduler against a live wasmtime guest pool, PluginUpdateCheck worker paths, ShelfFill live guest shelf, Notifier.Delivery delivery/cancellation.
- `crates/server/tests/plugins_api.rs`: route auth, lifecycle, settings/ceilings, instances, logs, sources CRUD, OpenAPI shape/ids, page-session, frame-token page GET/POST/OPTIONS (root + wildcard), payload identity/query/body/config, CORS/CSP hardening.
- SPA component tests (`web/src/features/plugins/*.test.tsx`): `AdminPluginsPage.test.tsx`, `IntegrationsPage.test.tsx`, `PluginPage.test.tsx`, `PluginActivityPage.test.tsx` cover the four plugin pages against `stubApi`.
- `PARITY.toml`: ledger. The four plugin pages are `verified` with Playwright e2e evidence (component tests also in `notes`) and the `SIMPLIFIED:` gaps listed there; the five plugin job workers are `verified` with execution-path evidence in `tests/jobs.rs`. `web/e2e/plugins.spec.ts` covers `/admin/plugins` sideload/logs/remove and `/plugins/:slug` + activity + `/integrations` against a real sideloaded component.
- Run scoped checks: `cargo nextest run -p mydia-plugins`, `cargo nextest run -p mydia-server --test plugins_api`, `cargo clippy -p mydia-plugins --all-targets -- -D warnings`, `pnpm -C web test`, `pnpm -C web build`, and `pnpm -C web e2e` (plugins/quality specs).

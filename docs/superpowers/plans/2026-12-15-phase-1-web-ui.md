# Phase 1: Web UI on a Real Library — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** On a copy of a real install, on SQLite and Postgres, an admin logs in to the SPA, browses the whole library, and manages users, API keys, general settings and library paths. Those pages and routes are `verified`, and differential replay runs for `/api/v1`.

**Architecture:** The kernel gains auth (a `Principal` in `mydia-core`; extractors and an `Authenticator` trait in `mydia-http`), a typed service registry so slices can offer hooks to each other without crate cycles, a reloadable config with a settings registry, and an SSE endpoint. `accounts` implements authentication with Elixir-compatible credentials: bcrypt passwords, Guardian HS512 JWTs, Argon2 API keys and Plug.Crypto-encrypted TOTP secrets. `settings`, `library` (read side) and `system` (activity and status) add REST APIs. The SPA ports the LiveView pages and uses translations imported from Elixir's gettext catalogs.

**Tech Stack:** As Phase 0, plus: `bcrypt`, `argon2`, `jsonwebtoken`, `chacha20poly1305`, `pbkdf2`, `hmac`, `sha1`, `sha2`, `totp-lite` (or an equivalent RFC 6238 implementation), `arc-swap`, `chrono-tz`, `async-trait`, `axum-extra` (cookies), `tokio-stream`, `unicode-normalization`. SPA: `@tanstack/react-query` and `@tanstack/react-router` (already installed); no new runtime dependencies for i18n.

**Spec:** `docs/superpowers/specs/2026-12-14-mydia-rs-port-design.md`. Roadmap: `docs/plan/roadmap.md`, Phase 1. Elixir source of truth: `../mydia` at `870a9ecb0`. Elixir paths below are relative to `../mydia`.

## Global Constraints

- Everything from the Phase 0 plan's Global Constraints still holds: toolchain `1.97.0`, Elixir on-disk encodings, slices never write backend-specific SQL, every DB test runs on both backends, and the config precedence.
- Slice dependency direction (Cargo; no cycles): `accounts → settings → library`; `downloads → library`. `system` and `library` depend on no slice. Anything that would invert an arrow goes through a kernel trait in `Services` or through an event.
- Roles: `guest < readonly < user < admin` (Elixir `@role_hierarchy`). Admins are never restricted. "Can edit media" means `user` or `admin`.
- Credentials match Elixir so existing installs and the player keep working:
  - Passwords are bcrypt `$2b$`, cost 12; verification also accepts `$2a$`/`$2y$`. Minimum length is 8, with no maximum.
  - JWTs use Guardian's HS512 format. The secret is the raw bytes of `server.guardian_secret_key` (env `GUARDIAN_SECRET_KEY`). Claims: `iss` = `aud` = `"mydia"`, `typ` = `"access"`, `sub` = the user UUID, `jti` = a UUIDv4, `iat`, `nbf = iat - 1`, `exp = iat + 30 days`. Allowed clock drift is 2 s.
  - API keys are `"mydia_ak_"` followed by 32 characters from `[A-Za-z0-9]`. `key_prefix` is `"mydia_ak_"` followed by the first 8 of those characters. `key_hash` is Argon2id with m=65536, t=3, p=4 and a 32-byte hash. Keys are read from the `x-api-key` header, then the `?api_key=` query parameter.
  - TOTP secrets are stored as Plug.Crypto `"XCP."` tokens: XChaCha20-Poly1305 with AAD `"A128GCM"` and the body `base64url_nopad(iv[24] ‖ tag[16] ‖ ciphertext)`. The key is PBKDF2-HMAC-SHA256 over `server.secret_key_base` with salt `"user totp secret"`, 1000 iterations and length 32. Codes have a 30 s step, and the current and previous steps are both accepted. A step is rejected if it is `<= totp_last_used_at` (replay guard).
- The boot sequence refuses to start when `server.guardian_secret_key` is unset or shorter than 32 characters after trimming (Elixir prod behaviour). Tests and e2e set it.
- The SPA session is an HttpOnly, `SameSite=Lax`, `Path=/` cookie named `mydia_session`. It holds a Guardian-compatible access JWT and has `Max-Age` 2592000 (30 days), plus `Secure` when `server.url_scheme == "https"`. Elixir's Phoenix `_mydia_key` cookie is not read, so users log in again after switching servers.
- CSRF protection: a request authenticated by the session cookie with a method other than GET, HEAD or OPTIONS must carry the header `x-mydia-csrf: 1`. Otherwise it gets 403 `{"error":"Forbidden","message":"Missing CSRF header"}`. Bearer and API-key requests are exempt. The generated SPA client always sends the header.
- Credential precedence: session cookie, then `Authorization: Bearer` (regex `^Bearer:?\s+(.*)$`, case-insensitive), then the API key. An invalid cookie or bearer token is a 401 and is never silently ignored. An invalid API key is a 401 `"Invalid API key"`.
- Auth rejections use Elixir's JSON shape on every route:
  - 401 `{"error":"Unauthorized","message":"You must be logged in to access this resource"}`
  - 403 `{"error":"Forbidden","message":"You do not have permission to access this resource"}`
  - 429 `{"error":"Too Many Requests","message":"Rate limit exceeded"}`
  - Every other error keeps the kernel `ApiError` shape.
- Rate limits are in-memory, fixed windows that count failures only. Login: 10 per username and 50 per IP per 900 s, checked IP first; a success resets both buckets. Bad API keys: 10 per IP per 3600 s, and the 11th attempt gets 429. TOTP: per user, counted before the code is checked, with the limit and window copied from `reserve_second_factor_attempt` in `lib/mydia/accounts.ex`. Calendar feed: 10 bad tokens per IP per 3600 s, then 429. The client IP is the socket peer address (Elixir does not trust `X-Forwarded-For`).
- Translations: SPA strings are written as gettext msgids, in English, using exactly the Elixir msgid wherever the same UI string exists. Locales are `en` (source), `es`, `pt_BR`, `sr` and `cnr`. Locale resolution order: the user's `interface_language` unless it is `"auto"`, then `navigator.languages` (`pt-BR` matches `pt_BR`, then `pt`), then `ui.default_locale`, then `en`.
- Media images: `https://image.tmdb.org/t/p/{size}{path}` for TMDB paths. Values starting with `http` or `/generated/` pass through unchanged. The placeholder is `/images/no-poster.svg`, copied from `../mydia/priv/static/images/` along with the logo. Sizes: poster `w500` (`w342` on home cards), backdrop `w1280`, profile `w185`, still `w300`. The effective poster is `poster_override` or `metadata.poster_path`.
- Every new REST handler has a `utoipa::path` and appears in `/api/v1/openapi.json`. After a handler change, run `pnpm -C web gen:api` and commit `web/src/api/schema.d.ts`.
- Parity: an entry becomes `verified` only when its evidence names a passing Rust test (nextest JUnit) or a Playwright test (Playwright JUnit). An entry whose page or route is only partly done ends this phase as `ported`, with `notes` listing what is missing.

## Scope decisions (deviations from the roadmap table, recorded in Task 27)

- `/admin/dashboard` moves to **Phase 2**. In Elixir it is a playback dashboard (HLS sessions, plays, transcodes), so everything it shows belongs to `streaming`.
- `/sections/:id`, `/sections/new` and the exclusion of exclusive sections from `/movies`, `/tv` and counts move to **Phase 3** with `collections`. Sections are pinned smart collections in the `collections` table.
- Deferred page parts:
  - `/`: only the library-backed widgets (`recently_added`, `recently_added_movies`, `recently_added_tv`, `library_stats` counts, `episodes`). Hero, trending, regional and shelves come in Phase 3. `system_health` comes in Phase 5. Storage breakdown comes in Phase 3.
  - `/profile`: no avatar upload, 2FA enrolment, passkeys, OIDC link or add-defaults.
  - `/admin/users`: no request statistics column (Phase 4).
  - `/admin/settings`: only the category sections, the invalid-settings alert and the Language section's `ui.default_locale`. Themes, proxy, VPN, Smart Space and the other language keys are Phase 5.
  - Listing: no playback progress bar (Phase 2).
  - Detail page: no timeline, downloads, subtitles, quality profile, target library or poster picker. These come in the phase of their owning slice.
  - Those pages end Phase 1 as `ported`. The pages named in the exit criteria (login, setup, `/movies`, `/tv`, `/media/:id` and aliases, `/calendar`, `/admin/users`, `/admin/api-keys`, `/admin/library-paths`, `/activity`, `/admin/status`) must be `verified`.
- `POST /api/v1/media/:id/match` needs the metadata provider and stays `todo` until Phase 3. `GET /api/v1/library/export` needs quality profile names and stays `todo` until Phase 3.
- Login accepts TOTP and recovery codes as the second factor. An account whose only second factor is a passkey is refused with `"Sign in with your passkey is not available yet; use a recovery code"` until Phase 5.

## Review Focus

1. **Credentials created by Elixir work unchanged.** This covers a bcrypt password hash, an Argon2 API key sent through `x-api-key` and through `?api_key=`, and a Guardian JWT that the Elixir player holds. A JWT that mydia-rs issues must also verify in Elixir. Pinned by fixture tests in Task 6.
2. **A restricted user never sees an item outside their restrictions** (`allowed_categories`, `max_content_age`; a NULL category and an unrated item are hidden under a limit). This holds in the listing, counts, detail (404), episode edits, calendar, ICS feed, home widgets and `/api/v1/media/:id`. Pinned by the `restricted_user_*` tests in Tasks 18–20.
3. **An admin with TOTP enabled on the real install can log in.** The secret Elixir encrypted decrypts, a replayed step is refused, and a recovery code is consumed exactly once. Pinned in Task 7.
4. **A `config_settings` row written by Elixir for a key mydia-rs does not know yet** (e.g. `vpn.provider`) is never reported as invalid, never deleted, and still reaches the overlay. Pinned in Task 15.
5. **Demoting or deleting the last admin is refused even when two requests race.** The same holds for `/setup`: two concurrent requests create exactly one admin. Pinned in Tasks 8 and 9.

---

## File Structure

```
crates/kernel/core/src/auth.rs             Role, Restrictions, Principal, AuthMethod
crates/kernel/config/src/{handle.rs,registry.rs}   ConfigHandle (reloadable), SettingDef, SettingsRegistry, Resolved
crates/kernel/events/src/{lib.rs,activity.rs}      Audience on Event/Envelope; ActivityRecord
crates/kernel/http/src/{services.rs,auth.rs,csrf.rs,sse.rs,feature.rs,state.rs,router.rs}
crates/server/src/{lib.rs,features.rs}     boot: provide → state → start; legacy and browser routes
crates/features/accounts/src/
  crypto/{password.rs,jwt.rs,api_key.rs,totp.rs,limiter.rs}
  users.rs prefs.rs restrictions.rs feed.rs authn.rs api/{session.rs,me.rs,admin.rs,keys.rs,browser.rs} settings.rs
crates/features/accounts/tests/{crypto.rs,users.rs,session.rs,admin_api.rs}  fixtures/ (generated by scripts/gen-auth-fixtures.exs)
crates/features/settings/src/{config_api.rs,general.rs,library_paths.rs,api.rs,browser.rs}
crates/features/library/src/{scope.rs,listing/{mod.rs,sort.rs,status.rs},detail.rs,edits.rs,calendar.rs,ics.rs,home.rs,hooks.rs,api.rs,legacy.rs,settings.rs}
crates/features/downloads/src/activity.rs  DownloadActivity impl (read-only)
crates/features/system/src/{recorder.rs,activity.rs,visibility.rs,status.rs,api.rs,browser.rs}
parity/src/replay.rs, parity/replay/v1.toml
scripts/gen-auth-fixtures.exs, scripts/import-gettext.mjs
web/src/i18n/{index.ts,locales/*.json}
web/src/app/{Shell.tsx,Sidebar.tsx,auth.ts,events.ts,theme.ts,media.ts}
web/src/features/accounts/  web/src/features/settings/  web/src/features/library/  web/src/features/system/
web/e2e/{setup.spec.ts,accounts.spec.ts,settings.spec.ts,library.spec.ts,system.spec.ts,fixtures/library.sql,seed.ts}
```

---

### Task 1: Reloadable config and the settings registry

**Files:**
- Create: `crates/kernel/config/src/handle.rs`, `crates/kernel/config/src/registry.rs`
- Modify: `crates/kernel/config/src/lib.rs`
- Test: `crates/kernel/config/tests/registry.rs`

**Interfaces:**
- Produces:
  - `enum SettingKind { Bool, Int, String, List, Select(&'static [&'static str]) }`
  - `struct SettingDef { key: &'static str, category: &'static str, label: &'static str, kind: SettingKind, env: &'static [&'static str], secret: bool, editable: bool, placeholder: Option<&'static str> }`. `category` is the stored `config_settings.category` (e.g. `"server"`, `"auth"`).
  - `struct SettingsRegistry` with `new(Vec<SettingDef>) -> Result<Self, ConfigError>` (rejects a duplicate key), `get(&str) -> Option<&SettingDef>`, and `all() -> &[SettingDef]`.
  - `enum Source { Env, Database, Yaml, Default }`, serialized as `environment_variable | database | yaml | default`.
  - `struct Resolved { value: Option<serde_json::Value>, source: Source, env_var: Option<&'static str> }`
  - `Config::resolve(&self, key: &str, kind: &SettingKind, env: &[&str]) -> Resolved`
  - `Config::overlay_rows(&self) -> &BTreeMap<String, String>`
  - `fn parse_value(kind: &SettingKind, raw: &str) -> Result<serde_json::Value, String>`. Booleans accept `true|false|1|0|yes|on`; integers must parse completely; lists split on commas, are trimmed and drop empty parts; `Select` must be one of the options.
  - `struct ConfigHandle` (`Clone`, backed by `arc_swap::ArcSwap<Config>`) with `new(Config, LoadOptions)`, `current() -> Arc<Config>`, and `async reload(&self, db: &Db) -> Result<(), ConfigError>`. On error, `reload` keeps the previous config.
- [ ] **Step 1:** Write failing tests:
  - `resolve_reports_env_over_database_over_yaml_over_default`: one key set in all four layers, then layers removed one by one. The source follows that order, and `env_var` names the variable that won.
  - `parse_value_matches_elixir_casts`: `"yes"`→true, `"12x"` for Int → Err, `" a, ,b "` for List → `["a","b"]`.
  - `registry_rejects_duplicate_keys`.
  - `reload_picks_up_new_overlay_rows_and_keeps_old_config_on_error`: insert a `config_settings` row, call `reload`, and the value changes. Then insert a row that makes a typed section invalid; `reload` returns Err and `current()` still has the old value.
- [ ] **Step 2:** Run `cargo nextest run -p mydia-config`. Expected: FAIL (missing items).
- [ ] **Step 3:** Implement. `resolve` reuses `Layers` (YAML dict lookup by dotted path, the overlay map, then env in `env` order). The default comes from whichever section `type_template` owns the key prefix when it is a kernel section; otherwise it is `None` with source `Default`.
- [ ] **Step 4:** Run the tests and `cargo clippy -p mydia-config --all-targets -- -D warnings`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(config): reloadable config handle and settings registry"`.

### Task 2: Principal, services, Feature hooks, boot wiring

**Files:**
- Create: `crates/kernel/core/src/auth.rs`, `crates/kernel/http/src/services.rs`
- Modify: `crates/kernel/http/src/{feature.rs,state.rs,router.rs,openapi.rs,lib.rs}`, `crates/server/src/lib.rs`, `crates/kernel/events/src/lib.rs`
- Test: `crates/kernel/core/src/auth.rs` (unit), `crates/kernel/http/tests/services.rs`, `crates/server/tests/boot.rs` (existing; extend)

**Interfaces:**
- Consumes: `ConfigHandle`, `SettingDef`, `SettingsRegistry` (Task 1).
- Produces:
  - `mydia_core::auth`:
    - `enum Role { Guest, Readonly, User, Admin }`: `Ord`, `parse(&str) -> Option<Role>`, `as_str()`.
    - `struct Restrictions { allowed_categories: Option<Vec<String>>, max_content_age: Option<i32> }`: `is_unrestricted()`. An empty category list is treated as `None`.
    - `enum AuthMethod { Session, Bearer, ApiKey, CalendarFeed }`
    - `struct Principal { user_id: Uuid, role: Role, restrictions: Restrictions, time_zone: Option<String>, method: AuthMethod }`
      - `Principal::new(...)` clears restrictions for admins.
      - `at_least(Role) -> bool`, `is_admin()`, `can_edit_media()` (user or admin).
      - `today(&self, now: DateTime<Utc>) -> NaiveDate` converts through `chrono_tz`; an unknown zone or `None` means UTC.
  - `mydia_http::services`:
    - `ServicesBuilder::insert<T: ?Sized + Send + Sync + 'static>(&mut self, Arc<T>)` (a later insert of the same `T` is a boot error), `build() -> Services`.
    - `Services: Clone`, `get<T: ?Sized + Send + Sync + 'static>() -> Option<Arc<T>>`.
  - `mydia_http::ProvideCtx { db: Db, events: EventBus, clock: Arc<dyn Clock>, config: ConfigHandle }`
  - `Feature` gains default methods:
    - `fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> { Ok(()) }`
    - `fn settings(&self) -> Vec<SettingDef> { vec![] }`
    - `fn legacy_routes(&self) -> Router<AppState>` merged at `/api/v1` with absolute paths, for Elixir routes outside `/api/v1/{name}`, and `fn legacy_openapi(&self) -> OpenApi` merged unprefixed.
    - `fn browser_routes(&self) -> Router<AppState>` merged at `/`, before the SPA fallback.
    - `fn start(&self, state: &AppState) {}` spawns background tasks.
  - `AppState` becomes `{ db, events, config: ConfigHandle, clock, services: Services, settings: Arc<SettingsRegistry> }`.
  - `mydia_events::Event` gains `fn audience(&self) -> Audience { Audience::Everyone }`.
    - `enum Audience { Everyone, MinRole(Role), UserOrMinRole(Uuid, Role), Nobody }`.
    - `Envelope` gains `audience: Audience`, marked `#[serde(skip)]`.
    - `mydia-events` now depends on `mydia-core` for `Role`; it already does for `Clock`.
- [ ] **Step 1:** Write failing tests:
  - `role_order_matches_elixir_hierarchy`: guest<readonly<user<admin; `parse("admin")`; `parse("x") == None`.
  - `admin_principal_is_never_restricted`.
  - `today_uses_the_principal_time_zone`: 2026-01-01T03:00Z in `America/New_York` is 2025-12-31.
  - `services_return_trait_objects_by_type`: insert an `Arc<dyn Greeter>` and get it back.
  - `duplicate_service_is_an_error`.
  - Server boot: `boot_runs_provide_then_start_and_mounts_browser_and_legacy_routes`, using a test feature whose browser route `GET /x-test` returns 200 and whose legacy route `GET /api/v1/x-legacy` returns 200. `GET /nope` still gets the SPA; `GET /api/v1/nope` gets a JSON 404.
  - `boot_refuses_short_guardian_secret`: a 31-character `GUARDIAN_SECRET_KEY` gives `BootError::Config` naming `server.guardian_secret_key`.
- [ ] **Step 2:** Run `cargo nextest run -p mydia-core -p mydia-http -p mydia-server`. Expected: FAIL.
- [ ] **Step 3:** Implement.
  - Boot order in `run`:
    1. bootstrap config
    2. connect and migrate
    3. `ConfigHandle`
    4. collect `settings()` from every feature into `SettingsRegistry` (kernel defs for `server.*` and `database.*` from the table in Task 15)
    5. call each feature's `provide` in `features()` order; an Err becomes `BootError::Feature { feature, message }`
    6. build `AppState`
    7. call each feature's `start`
    8. assemble the router: `api_router` (feature legacy routes merged inside the `/api/v1` nest), then every `browser_routes()` merged, then the SPA fallback
  - The guardian-secret check runs in step 1.
  - Update `web/playwright.config.ts` `webServer.env` with `GUARDIAN_SECRET_KEY: "e2e-secret-key-that-is-at-least-32-chars"` and `SECRET_KEY_BASE` (64 chars). Update existing server tests to set them.
- [ ] **Step 4:** Run the tests, `cargo clippy --workspace --all-targets -- -D warnings`, and `pnpm -C web e2e` (the smoke test still passes). Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(http): principal, service registry, feature hooks for provide/start/browser routes"`.

### Task 3: Auth extractors and CSRF

**Files:**
- Create: `crates/kernel/http/src/auth.rs`, `crates/kernel/http/src/csrf.rs`
- Test: `crates/kernel/http/tests/auth.rs`

**Interfaces:**
- Consumes: `Principal`, `Services` (Task 2).
- Produces:
  - `struct Credentials { session: Option<String>, bearer: Option<String>, api_key: Option<String>, ip: IpAddr }`. It is parsed from the cookie `mydia_session`, the `Authorization` header (Elixir regex) and `x-api-key`, then `?api_key=`. The IP comes from `ConnectInfo<SocketAddr>`, falling back to `0.0.0.0` in tests without ConnectInfo.
  - `enum AuthFailure { InvalidToken, TokenExpired, InvalidApiKey, RateLimited }`. Each maps to a 401 with Elixir's messages (`"Invalid authentication token"`, `"Your session has expired. Please log in again"`, `"Invalid API key"`), or a 429 for `RateLimited`.
  - `#[async_trait] trait Authenticator: Send + Sync` with:
    - `async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure>`
    - `async fn calendar_feed(&self, token: &str, ip: IpAddr) -> Result<Option<Principal>, AuthFailure>`
  - Extractors (each resolves the `Arc<dyn Authenticator>` from `Services`; with none registered, every request is anonymous):
    - `MaybeUser(Option<Principal>)`
    - `CurrentUser(Principal)`: 401 when anonymous.
    - `AtLeast<const R: u8>(Principal)` with aliases `AdminUser = AtLeast<3>` and `EditorUser = AtLeast<2>`: 403 when below.
    - The principal is cached in request extensions, so several extractors authenticate once.
  - `csrf_layer()`: applied by `api_router` to all of `/api/v1`, and by the server to browser routes. It runs after authentication and rejects unsafe methods when `Principal.method == Session` and the header `x-mydia-csrf` is not `1`.
- [ ] **Step 1:** Write failing tests against a router with a fake authenticator. The fake maps `session "s-user"`, `bearer "b-admin"` and `api_key "k-user"` to principals, and `bearer "bad"` to `InvalidToken`.
  - `session_beats_bearer`
  - `invalid_bearer_is_401_with_elixir_body`: body equals `{"error":"Unauthorized","message":"Invalid authentication token"}`.
  - `api_key_from_query_param_when_no_header`
  - `anonymous_current_user_is_401_with_elixir_body`
  - `user_on_admin_route_is_403_with_elixir_body`
  - `cookie_post_without_csrf_header_is_403`
  - `cookie_post_with_csrf_header_passes`
  - `bearer_post_without_csrf_header_passes`
  - `get_with_cookie_needs_no_csrf_header`
  - `authenticates_once_per_request`: the fake counts calls; two extractors on one handler produce 1 call.
- [ ] **Step 2:** Run `cargo nextest run -p mydia-http`. Expected: FAIL.
- [ ] **Step 3:** Implement. Serve the server with `into_make_service_with_connect_info::<SocketAddr>()`.
- [ ] **Step 4:** Run the tests and clippy. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(http): auth extractors, Authenticator trait, CSRF header check"`.

### Task 4: Server-Sent Events

**Files:**
- Create: `crates/kernel/http/src/sse.rs`
- Modify: `crates/kernel/http/src/router.rs`, `crates/kernel/http/src/openapi.rs`
- Test: `crates/kernel/http/tests/sse.rs`

**Interfaces:**
- Consumes: `Envelope.audience` (Task 2), `CurrentUser` (Task 3).
- Produces: `GET /api/v1/events?topics=a,b`, which needs authentication.
  - Each delivered envelope is an SSE `event: <topic>` with `data: {"topic","at","payload"}`.
  - An envelope is sent only when its audience admits the principal: `Everyone`; `MinRole(r)` if `at_least(r)`; `UserOrMinRole(u, r)` if the principal's id is `u` or `at_least(r)`; never for `Nobody`.
  - It is sent only when `topics` is absent or contains the topic.
  - Keep-alive comment every 15 s.
  - On `RecvError::Lagged`, the server sends `event: resync` with `data: {}` and keeps going. The SPA refetches everything on `resync`.
- [ ] **Step 1:** Write failing tests:
  - `streams_only_requested_topics`
  - `audience_filters_by_role_and_user`: an admin sees a `MinRole(Admin)` event, and a user does not; a user sees `UserOrMinRole(self, Admin)`, and another user does not.
  - `nobody_audience_is_never_streamed`
  - `lag_sends_resync`: bus capacity 2, publish 5 before reading.
  - `anonymous_is_401`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement with `axum::response::sse` and `tokio_stream::wrappers::BroadcastStream`.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(http): SSE endpoint with topic and audience filtering"`.

### Task 5: Playwright evidence in the parity check

**Files:**
- Modify: `parity/src/check.rs`, `parity/src/main.rs`, `web/playwright.config.ts`, `.github/workflows/ci.yml`, `AGENTS.md`
- Test: `parity/tests/check.rs`

**Interfaces:**
- Produces:
  - `parity check --junit a.xml --junit b.xml`: `--junit` is repeatable, and the cases from all reports are merged with the worst outcome kept.
  - Playwright writes `web/test-results/junit.xml`. An e2e evidence string is `<classname>::<name>` exactly as Playwright's JUnit reporter writes them. Confirm the attribute values from a real run in Step 3 and record the format in root `AGENTS.md`, e.g. `accounts.spec.ts::admin_creates_a_user`. E2e test titles are snake_case, as in `smoke.spec.ts`.
- [ ] **Step 1:** Write the failing test `merges_cases_from_several_reports`: one report passes `a::x`, another fails `a::x`, so the result is Failed. `b::y` comes from the second report only.
- [ ] **Step 2:** Run `cargo nextest run -p mydia-parity`. Expected: FAIL.
- [ ] **Step 3:** Implement. Add `reporter: [["list"], ["junit", { outputFile: "test-results/junit.xml" }]]` to the Playwright config. In CI, the `web` job uploads `web/test-results/junit.xml` as artifact `e2e-junit`, and `parity` gets `needs: [rust, web]` and runs `check --junit junit.xml --junit e2e/junit.xml`.
- [ ] **Step 4:** Run the parity tests and `pnpm -C web e2e`, then inspect `web/test-results/junit.xml`. Expected: PASS; the file exists.
- [ ] **Step 5:** Commit: `git commit -m "feat(parity): accept several JUnit reports; Playwright writes JUnit"`.

### Task 6: Elixir-compatible passwords, JWTs, API keys and rate limiter

**Files:**
- Create: `scripts/gen-auth-fixtures.exs`, `crates/features/accounts/tests/fixtures/auth.json`
- Create: `crates/features/accounts/src/crypto/{mod.rs,password.rs,jwt.rs,api_key.rs,limiter.rs}`
- Test: `crates/features/accounts/tests/crypto.rs`

**Interfaces:**
- Produces (module `mydia_accounts::crypto`, `pub(crate)` except where noted):
  - `password::hash(&str) -> Result<String, AccountsError>` (bcrypt cost 12; cost 4 under `cfg(test)` and the `fast-hash` dev feature), `password::verify(&str, Option<&str>) -> bool`, `password::dummy_verify()`. `dummy_verify` runs one bcrypt verify against a fixed hash so a login for an unknown user takes the same time; this deliberately fixes the Elixir timing gap.
  - `jwt::Issuer::new(secret: &[u8])`
    - `issue(user_id: Uuid, extra: serde_json::Map, now: DateTime<Utc>) -> (String, DateTime<Utc>)`
    - `verify(token: &str, now: DateTime<Utc>) -> Result<Claims, JwtError { Invalid, Expired }>` checks HS512, `iss == "mydia"`, `typ == "access"` and exp/nbf with 2 s drift.
    - `Claims { sub: String, jti: String, exp: i64, device_id: Option<String> }`
  - `api_key::generate() -> (plain: String, prefix: String)`, `api_key::hash(&str) -> String` (Argon2id; test params m=8, t=1 when the dev feature is on), `api_key::verify(&str, &str) -> bool`.
  - `limiter::RateLimiter::new(clock)` with `check(bucket: &str, max: u32, window: Duration) -> bool` (true while under the limit), `record_failure(bucket, window)`, `reserve(bucket, max, window) -> bool` (increments first, then checks), and `reset(bucket)`. A background sweep every 10 min drops expired buckets.
  - `pub enum AccountsError` (thiserror, `Classify`). It is grown by later tasks.
- [ ] **Step 1:** Write `scripts/gen-auth-fixtures.exs`, run with `cd ../mydia && MIX_ENV=test mix run <path>`. It writes JSON with:
  - a bcrypt hash of `"correct horse"` (cost 4 per test config);
  - a Guardian access token for user `11111111-1111-4111-8111-111111111111`, from `Mydia.Auth.Guardian.encode_and_sign(%Mydia.Accounts.User{id: ...}, %{"device_id" => "d1"})` with secret `"test-secret-key-for-jwt-signing"`, plus its `exp`;
  - an expired token, built with `ttl: {-1, :hour}`;
  - an Argon2 hash of a key from Elixir's `generate_api_key` logic, with the plain key.
  The script also takes a token string as its first argument and prints Guardian's `decode_and_verify` result, so a token issued by Rust can be checked against Elixir. Commit the JSON.
- [ ] **Step 2:** Write failing tests:
  - `verifies_elixir_bcrypt_hash`; `rejects_wrong_password`; `none_hash_never_verifies`.
  - `verifies_elixir_guardian_token`: sub, `device_id == "d1"`, with a clock fixed before exp.
  - `rejects_expired_elixir_token_as_expired`.
  - `rejects_token_with_other_typ`: re-sign the fixture claims with `typ = "media_access"` using the same secret.
  - `rust_token_has_guardian_claims`: decode without verification and assert iss, aud, typ, jti format, `nbf == iat-1`, `exp-iat == 2_592_000`.
  - `verifies_elixir_argon2_api_key`.
  - `generated_key_matches_elixir_shape`: regex `^mydia_ak_[A-Za-z0-9]{32}$`, and the prefix is the first 17 characters.
  - `limiter_blocks_after_max_failures_and_resets`: 10 failures allowed, the 11th check is false, and after the window passes (FixedClock advanced) it is true again.
- [ ] **Step 3:** Run `cargo nextest run -p mydia-accounts --test crypto`. Expected: FAIL.
- [ ] **Step 4:** Implement with the `bcrypt`, `jsonwebtoken` (Algorithm::HS512, `validate_aud = false` with aud checked by hand, `leeway = 2`) and `argon2` crates.
- [ ] **Step 5:** Run. Expected: PASS. Then issue a Rust token with the fixture secret, run `cd ../mydia && MIX_ENV=test mix run <script> <token>`, and confirm Elixir prints `{:ok, ...}`. Record the command in `crates/features/accounts/AGENTS.md`.
- [ ] **Step 6:** Commit: `git commit -m "feat(accounts): Elixir-compatible password, JWT, API key primitives and rate limiter"`.

### Task 7: TOTP second factor

**Files:**
- Create: `crates/features/accounts/src/crypto/totp.rs`
- Modify: `scripts/gen-auth-fixtures.exs`, `crates/features/accounts/tests/fixtures/auth.json`
- Test: `crates/features/accounts/tests/crypto.rs`

**Interfaces:**
- Produces:
  - `totp::decrypt_secret(token: &str, secret_key_base: &str) -> Option<Vec<u8>>` (format in Global Constraints)
  - `totp::check(secret: &[u8], code: &str, last_used: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Option<DateTime<Utc>>`, which returns the matched step time
  - `totp::normalize(code: &str) -> Code`
    - `enum Code { Totp(String), Recovery(String), Invalid }`
    - Whitespace and `-` are stripped and the rest lowercased. `^\d{6}$` is TOTP, `^[a-z2-7]{10}$` is a recovery code.
    - A recovery code is checked with bcrypt against unused `user_recovery_codes.code_hash`.
- [ ] **Step 1:** Extend the fixture script with: `secret_key_base` = the test config's value; a fixed raw secret of 20 bytes; `Mydia.Accounts.TOTP.encrypt(raw)` output; `NimbleTOTP.verification_code(raw, time: 1_700_000_010)` (current step) and the code for the previous step; and `Bcrypt.hash_pwd_salt("abcde23456")` for a recovery code. Regenerate and commit.
- [ ] **Step 2:** Write failing tests:
  - `decrypts_elixir_totp_secret`
  - `wrong_secret_key_base_does_not_decrypt`
  - `accepts_current_and_previous_step`
  - `rejects_replayed_step`: `last_used` = the step time, so the same code is refused.
  - `normalizes_codes`: `"123 456"` is Totp, `"ABCDE-23456"` is Recovery, `"12345"` is Invalid.
- [ ] **Step 3:** Run. Expected: FAIL.
- [ ] **Step 4:** Implement with `pbkdf2::pbkdf2_hmac::<Sha256>` and `chacha20poly1305::XChaCha20Poly1305`. The code is the RFC 6238 SHA-1, 6-digit code, compared in constant time.
- [ ] **Step 5:** Run. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(accounts): TOTP verification compatible with Elixir-encrypted secrets"`.

### Task 8: Users, preferences, restrictions service

**Files:**
- Create: `crates/features/accounts/src/{users.rs,prefs.rs,restrictions.rs,settings.rs}`
- Modify: `crates/features/accounts/src/lib.rs`, `crates/features/accounts/Cargo.toml` (depend on `mydia-settings` for library path id checks)
- Test: `crates/features/accounts/tests/users.rs`

**Interfaces:**
- Consumes: crypto (Task 6); `mydia_settings::library_path_exists(db: &Db, id: Uuid) -> Result<bool, SettingsError>`. Add this function and `SettingsError` (thiserror, `Classify`) to settings in this task; Task 16 builds on both.
- Produces `pub struct Accounts { db, clock, events }` (public service API):
  - `user_count() -> u64`
  - `create_user(NewUser { username, email, display_name: Option, role: Role, password: Option<String> }) -> Result<User, AccountsError>`. Validation (Elixir `user.ex`):
    - username length 3..=50;
    - email must match `^[^\s]+@[^\s]+$`;
    - password length >= 8 when present;
    - case-sensitive uniqueness, with `AccountsError::Invalid { field, message }` and the Elixir messages `"has already been taken"`, `"must be a valid email"`, `"should be at least 8 character(s)"`, `"should be at least 3 character(s)"`, `"should be at most 50 character(s)"`.
  - `create_first_admin(NewUser) -> Result<User, AccountsError>` runs in one `write_txn`. It re-counts users inside the transaction and returns `Conflict("setup already completed")` if any exist. It requires a non-blank password.
  - `set_role(actor: &Principal, id, Role)`: last-admin guard inside `write_txn` (SQLite IMMEDIATE; on Postgres, lock the admin rows `FOR UPDATE` via sea-query `lock`). Error `Invalid { field: "role", message: "is the only admin left; promote another user to admin first" }`.
  - `delete_user(actor, id)`: refuses self (`"You cannot delete your own account"`) and the last admin. A foreign-key failure (e.g. `media_requests`) maps to `Conflict("Failed to delete user")`.
  - `set_password(id, &str)` and `change_own_password(id, current, new, confirm)`, with errors `"Current password is incorrect"` and `"does not match new password"`.
  - `update_profile(id, ProfileUpdate { display_name, avatar_url })`: `display_name` max 100; `avatar_url` is trimmed, blank becomes `None`, and it must match `^(https?://[^\s/]+|/generated/avatars/.+)`.
  - `reset_second_factors(id)` clears the `totp_*` columns and deletes recovery codes and passkeys.
  - `list_users(q: Option<&str>, role: Option<Role>) -> Vec<UserSummary>`. Search is case-insensitive over username, email and display_name, ordered by username.
  - `UserSummary` has id, username, email, display_name, role, `auth_type: Local|Oidc|Both`, last_login_at, has_totp, passkey_count, inserted_at.
  - `record_login(id)` sets `last_login_at`.
  - `restore_admin()` is called from `start`: if users exist and no admin does, the oldest user with a password becomes admin.
  - `preferences(user_id) -> serde_json::Map` lazily inserts the row with `on_conflict do nothing` and merges Elixir `@defaults`:
    - `metadata_language "en"`, `interface_language "auto"`, `theme "system"`
    - `close_manual_search_after_grab false`, `recommendations_expanded false`, `discover_hide_owned false`, `discover_show_ignored false`
    - `hide_player false`, `player_banner_dismissed false`
    - `clock_format "auto"`, `week_start "auto"`
  - `update_preferences(user_id, delta: Map) -> Result<Map, AccountsError>` merges the delta into the stored JSON. It validates the keys Elixir validates (list in `user_preference.ex:308-336`): enums, booleans, a time zone that parses with `chrono_tz`, `interface_language` in `auto` plus the locales, and library path ids that exist. The error message is `"invalid value for <key>: <value>"`. Unknown keys are stored untouched, because Elixir may have written them.
  - `restrictions(user_id) -> Restrictions`, `set_restrictions(user_id, allowed_categories: Vec<String>, max_content_age: Option<i32>)`, `clear_restrictions(user_id)`:
    - ages must be in `{0,7,12,14,16,18}`, otherwise `"Choose an age rating from the list"`;
    - admins are refused with `"Admins always have full access"`;
    - categories must be in `movie anime_movie cartoon_movie tv_show anime_series cartoon_series`;
    - each call publishes `accounts::RestrictionsChanged { user_id }` (topic `accounts.restrictions_changed`, audience `UserOrMinRole(user_id, Admin)`).
  - `AccountsFeature::settings()` returns the `auth.*` rows from the Task 15 table.
- [ ] **Step 1:** Write failing tests, each over `backends()`:
  - `create_user_validates_like_elixir` (one assertion per message above)
  - `first_admin_refused_when_users_exist`
  - `concurrent_first_admin_creates_one`: two `tokio::join!`ed calls; one Ok, one Conflict, `user_count == 1`
  - `blank_setup_password_rejected`
  - `last_admin_cannot_be_demoted`
  - `concurrent_demotions_leave_one_admin`: two admins, each demotes the other concurrently; exactly one succeeds
  - `cannot_delete_self`
  - `change_own_password_checks_current`
  - `preferences_defaults_and_merge_keep_unknown_keys`
  - `preferences_reject_bad_time_zone`
  - `restrictions_rejected_for_admin_and_bad_age`
  - `restore_admin_promotes_oldest_password_user`
- [ ] **Step 2:** Run `cargo nextest run -p mydia-accounts --test users`. Expected: FAIL.
- [ ] **Step 3:** Implement. `TextArray` columns are written only through `ActiveModel` (see the slice `AGENTS.md`).
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(accounts): user, preference and restriction services with admin guard"`.

### Task 9: Authenticator, session API, auth browser routes, calendar feed tokens

**Files:**
- Create: `crates/features/accounts/src/{authn.rs,feed.rs,api/mod.rs,api/session.rs,api/me.rs,api/browser.rs}`
- Test: `crates/features/accounts/tests/session.rs`

**Interfaces:**
- Consumes: Tasks 2, 3, 6, 7, 8.
- Produces:
  - `AccountsFeature::provide` reads `server.guardian_secret_key` and `server.secret_key_base` from the handle and registers `Arc<dyn Authenticator>` (`authn::AccountsAuthenticator`).
    - Session and bearer resolve the JWT, then the user, role and restrictions, plus `time_zone` from preferences. A valid token for a deleted user is anonymous.
    - API keys: look up candidates by `key_prefix` (first 17 characters), then fall back to rows with a NULL prefix. Each candidate needs `revoked_at` NULL, `expires_at` NULL or in the future, and a matching Argon2 hash. On success update `last_used_at`; on failure record against the IP bucket.
  - REST under `/api/v1/accounts`; bodies are JSON; `User` is `UserSummary` plus `preferences`:
    - `GET /bootstrap` (public) → `{needs_setup, local_enabled, oidc_enabled: false, default_locale, locales: ["en","es","pt_BR","sr","cnr"]}`.
    - `POST /setup {username, email, display_name?, password_mode: "custom"|"random", password?}` → 201 `{user, generated_password?}`.
      - `random` generates 24 base64url characters from 24 random bytes.
      - It sets the session cookie.
      - It refuses with 409 when users exist and with 403 when `auth.local_enabled` is false.
    - `POST /session {username, password}`:
      - the user is looked up by username, then by email;
      - `dummy_verify` runs for an unknown user;
      - limits as in Global Constraints;
      - 401 `{"error":{"code":"invalid_credentials","message":"Invalid username or password"}}`;
      - 429 with message `"Too many login attempts. Please try again later."`;
      - 403 `"Local authentication is disabled"`.
      - With a second factor present, it sets the short cookie `mydia_pending_2fa` (an HS512 JWT with `typ "pending_totp"`, 300 s) and returns 200 `{totp_required: true}`. Otherwise it sets the session cookie, records the login and returns 200 `{totp_required: false, user}`.
    - `POST /session/totp {code}` → 200 `{user}`.
      - 401 `"Invalid code"`.
      - 401 `"Sign-in expired, please try again"` when the pending cookie is missing or expired.
      - It consumes a recovery code (`used_at`) or advances `totp_last_used_at`.
    - `DELETE /session` → 204 and expires both cookies.
    - `GET /me` → `User`; `PATCH /me` (`ProfileUpdate`); `POST /me/password`; `PATCH /me/preferences` (a delta map) → the merged map.
    - `GET /me/calendar-feed` → `{enabled}`.
      - `POST /me/calendar-feed` → `{url}`: generates 32 random bytes as url-safe base64 without padding, stores the lowercase hex SHA-256 in `calendar_feed_tokens` (one row per user, replacing any old one) and returns `"{url_scheme}://{url_host}[:port]/calendar/feed/{token}.ics"` once.
      - `DELETE /me/calendar-feed`.
  - Browser routes (`browser_routes`):
    - `POST /auth/local/login` (form `user[username]`, `user[password]`): like `/session`; on success 302 to `/` with the cookie, to `/auth/login/totp` when 2FA is needed, otherwise 302 to `/auth/login?error=<code>`.
    - `GET /auth/logout`: clears the cookies, 302 to `/`.
    - `GET /auth/auto-login?token=`: verifies the JWT (any access token), sets it as the session cookie, 302 to `/`. An invalid token is a 302 to `/?error=invalid_token`; a missing param is a 400.
    - `GET /preferences`: 302 to `/profile` for an authenticated user, otherwise to `/auth/login`.
  - `Authenticator::calendar_feed(token)` strips `.ics`, looks up the hash, updates `last_used_at`, and rate-limits bad tokens per IP.
- [ ] **Step 1:** Write failing tests that drive the real router built from `AccountsFeature` on a migrated `TestDb`:
  - `bootstrap_reports_needs_setup_until_first_user`
  - `setup_creates_admin_and_logs_in`: the response sets `mydia_session`, and `GET /me` with that cookie is the admin
  - `setup_twice_is_409`
  - `login_with_username_or_email`
  - `login_wrong_password_is_401_and_unknown_user_takes_bcrypt_time`: the unknown-user call must take at least half the time of a known-user wrong-password call at cost 4
  - `eleventh_failed_login_for_username_is_429`
  - `login_with_totp_requires_second_step`
  - `recovery_code_works_once`
  - `api_key_auth_via_header_and_query_updates_last_used`
  - `revoked_or_expired_api_key_is_401`
  - `elixir_jwt_bearer_authenticates`: uses the fixture user id inserted into the DB with the fixture secret
  - `form_login_redirects_and_sets_cookie`
  - `auto_login_sets_cookie_from_token`
  - `logout_clears_cookie`
  - `calendar_feed_token_resolves_principal_and_regenerate_invalidates_old`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement. Cookies use `axum_extra::extract::cookie`.
- [ ] **Step 4:** Run, then `pnpm -C web gen:api`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(accounts): authenticator, session API, login/logout routes, calendar feed tokens"`.

### Task 10: Admin users and API keys REST

**Files:**
- Create: `crates/features/accounts/src/api/{admin.rs,keys.rs}`
- Test: `crates/features/accounts/tests/admin_api.rs`

**Interfaces:**
- Consumes: Tasks 8 and 9.
- Produces, under `/api/v1/accounts` (`AdminUser` unless noted):
  - `GET /users?q=&role=` → `[UserSummary + restrictions]`
  - `POST /users {username, email, display_name?, role, password_mode: "auto"|"manual", password?, password_confirmation?}` → 201 `{user, generated_password?}`. `auto` generates `base64url_nopad(12 random bytes)`, 16 characters. A confirmation mismatch gives `"does not match password"`.
  - `PATCH /users/{id}/role {role}`
  - `POST /users/{id}/password {password_mode, password?, password_confirmation?}` → `{generated_password?}`. A user without a password gets 422 `"This user has no local password to reset"`.
  - `POST /users/{id}/reset-2fa`
  - `PUT /users/{id}/restrictions {allowed_categories, max_content_age}` and `DELETE /users/{id}/restrictions`
  - `DELETE /users/{id}`
  - `GET /api-keys` (`CurrentUser`, own keys only) → `{keys: [{id, name, key_prefix, permissions, state: "active"|"revoked"|"expired", scope: "library"|"player", inserted_at, last_used_at, expires_at}], env_library_key: bool}`. `scope` is `"library"` when `"admin"` is in permissions. `env_library_key` is true when env `LIBRARY_API_KEY` is set.
  - `POST /api-keys {name (1..=100), expires_in_days: null|30|90|365}` (`AdminUser`) → 201 `{key, plain_key}`. `permissions = ["admin"]`; `expires_at = now + days`.
  - `POST /api-keys/{id}/revoke` and `DELETE /api-keys/{id}`: a key not owned by the caller is 404 `"That key no longer exists"`.
- [ ] **Step 1:** Write failing tests:
  - `non_admin_gets_403_on_user_admin_routes`
  - `create_user_auto_password_returns_it_once`
  - `manual_password_mismatch_is_422`
  - `demote_last_admin_is_422_with_elixir_message`
  - `restrictions_round_trip`
  - `api_key_lifecycle`: create, list shows active and the prefix, authenticate with `plain_key`, revoke, then the state is revoked and authentication fails
  - `cannot_touch_another_users_key`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement as thin handlers over `Accounts`.
- [ ] **Step 4:** Run; `pnpm -C web gen:api`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(accounts): admin user and API key endpoints"`.

### Task 11: SPA translations

**Files:**
- Create: `scripts/import-gettext.mjs`, `web/src/i18n/index.ts`, `web/src/i18n/index.test.ts`, `web/src/i18n/locales/{es,pt_BR,sr,cnr}.json`
- Modify: `web/package.json` (script `i18n:import`)

**Interfaces:**
- Produces:
  - `scripts/import-gettext.mjs <mydia-repo> <commit>` reads `priv/gettext/<locale>/LC_MESSAGES/{default,errors}.po` through `git show` and writes `{ "<msgid>": "<msgstr>" | ["<plural0>", ...] }`. Untranslated (empty) entries and fuzzy entries are skipped. Multiline strings are joined.
  - `web/src/i18n`:
    - `t(msgid: string, vars?: Record<string, string | number>): string` with `%{name}` interpolation
    - `nt(singular, plural, n, vars?)` with CLDR plural rules from `Intl.PluralRules`, `%{count}` bound to `n`
    - `setLocale(code)`, `resolveLocale({ preference, browser: readonly string[], instanceDefault }): string`
    - `useT()`, a hook that re-renders on a locale change
- [ ] **Step 1:** Write failing Vitest tests:
  - `interpolates_vars`
  - `falls_back_to_msgid_when_untranslated`
  - `plural_uses_locale_rules` (sr has 3 forms)
  - `resolve_locale_order`: the preference wins unless it is `"auto"`; `pt-BR` matches `pt_BR`; an unknown language falls through to the instance default, then `en`
- [ ] **Step 2:** Run `pnpm -C web test`. Expected: FAIL.
- [ ] **Step 3:** Implement. Run `node scripts/import-gettext.mjs ../mydia 870a9ecb0` and commit the JSON. Locale files load with dynamic `import()` so each is its own chunk.
- [ ] **Step 4:** Run `pnpm -C web test && pnpm -C web build`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(web): gettext-based translations imported from mydia"`.

### Task 12: SPA auth, shell, live updates

**Files:**
- Create: `web/src/app/{auth.ts,events.ts,theme.ts,media.ts,Sidebar.tsx,RequireRole.tsx}`, `web/src/features/accounts/{routes.tsx,LoginPage.tsx,SetupPage.tsx,TotpPage.tsx,*.test.tsx}`, `web/e2e/setup.spec.ts`
- Modify: `web/src/api/client.ts` (header `x-mydia-csrf: 1`; on a 401, invalidate `me`), `web/src/app/Shell.tsx`, `web/src/router.tsx`, `web/playwright.config.ts` (projects `setup`, then `app` with `dependencies: ["setup"]`; `workers: 1`)
- Copy: `../mydia/priv/static/images/{logo.svg,no-poster.svg}` into `web/public/images/`

**Interfaces:**
- Consumes: the accounts REST API (Tasks 9 and 10).
- Produces:
  - `useMe()`: a TanStack Query on `GET /api/v1/accounts/me`. A 401 resolves to `null`.
  - `requireAuth(minRole?)`: a router `beforeLoad` helper.
    - Anonymous: redirect to `/auth/login?next=<path>`, or to `/setup` when bootstrap says `needs_setup`.
    - Below `minRole`: redirect to `/`.
    - Every route except `/auth/*` and `/setup` uses it; `/admin/*` uses `"admin"`.
  - `useLiveEvents()`: one `EventSource('/api/v1/events')` per tab, mounted in `Shell`. It maps topics to query-key invalidations through a registry that feature folders extend: `registerEventInvalidations(topic, queryKeys[])`. `resync` invalidates everything.
  - `applyTheme(prefs)` sets `data-theme` and the radius attribute exactly as Phase 0's CSS expects (`theme`, `light_theme`, `dark_theme`, `radius`).
  - `posterUrl(path, size)`, `backdropUrl`, `stillUrl`, `profileUrl` implement the image rule in Global Constraints.
  - Sidebar entries (labels are the Elixir msgids), shown by role:
    - Home `/`, Movies `/movies` with count, TV Shows `/tv` with count, Calendar `/calendar`, Activity `/activity`
    - Admin group: Users, API Keys, Settings, Library Paths, Status
    - A user menu with Profile and Log out (`GET /auth/logout`)
  - Pages:
    - `/auth/login`: username and password, posting `/session`, then `/auth/login/totp` or `next`. Shows `?error=` messages.
    - `/setup`: username, email, display name, password mode custom/random; the random mode shows the generated password once with "Continue to Mydia".
    - `/auth/login/totp`: a code field.
- [ ] **Step 1:** Write failing Vitest tests:
  - `login_posts_credentials_and_navigates`
  - `login_shows_invalid_message`
  - `login_goes_to_totp_step`
  - `setup_random_password_shown_once`
  - `sidebar_hides_admin_for_user_role`
  - `client_sends_csrf_header`
- [ ] **Step 2:** Write the e2e test `setup.spec.ts::first_admin_setup_and_login`. It starts on an empty DB at `/`, is redirected to `/setup`, creates `admin`/`admin@example.com`/`password123`, lands on `/`, logs out, logs in again, and sees the sidebar Admin group. Save storage state to `e2e/.auth/admin.json` for the `app` project.
- [ ] **Step 3:** Run `pnpm -C web test`. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run `pnpm -C web test && pnpm -C web build && pnpm -C web e2e`. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(web): login, setup, TOTP step, authenticated shell and live updates"`.

### Task 13: SPA profile page

**Files:**
- Create: `web/src/features/accounts/ProfilePage.tsx`, `ProfilePage.test.tsx`; extend `web/e2e/accounts.spec.ts`

**Interfaces:**
- Consumes: `GET/PATCH /me`, `POST /me/password`, `PATCH /me/preferences`.
- Produces `/profile` with these sections:
  - Account info: username, email, role, auth type, last login.
  - Profile form: display name, avatar URL.
  - Change password, in a modal with current, new and confirm fields. It is shown only for local accounts. Client-side checks: required, min 8, `"does not match new password"`.
  - Preferences:
    - interface language (`auto` plus the locales; saving switches the locale immediately);
    - time zone (`Intl.supportedValuesOf('timeZone')`);
    - clock format `auto|12|24`, week start `auto|monday|sunday`;
    - theme mode, light/dark theme slots and radius, as in Elixir;
    - hide player.
  - Flash messages use Elixir msgids: `"Profile updated successfully"`, `"Password changed successfully"`, `"Could not save your theme"`, `"Could not save your date and time settings"`, `"Could not save your language"`.
- [ ] **Step 1:** Write failing tests:
  - `changes_password_and_shows_flash`
  - `wrong_current_password_shows_error`
  - `language_change_rerenders_in_new_locale`
- [ ] **Step 2:** Write the e2e test `accounts.spec.ts::profile_updates_display_name_and_theme`.
- [ ] **Step 3:** Run. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run unit tests, build and e2e. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(web): profile page"`.

### Task 14: SPA admin users and API keys pages

**Files:**
- Create: `web/src/features/accounts/{AdminUsersPage.tsx,AdminApiKeysPage.tsx,*.test.tsx}`; extend `web/e2e/accounts.spec.ts`

**Interfaces:**
- Consumes: Task 10 endpoints.
- Produces:
  - `/admin/users`:
    - Table columns: User, Auth Type, Role, Last Login, with 2FA and passkey badges.
    - Search box (`?q=`) and role filter (`?role=`).
    - Create-user modal in auto/manual mode; the auto password is shown once.
    - Change role; reset password (auto/manual); reset 2FA.
    - Library access modal for non-admins: category checkboxes, age select `0/7/12/14/16/18`, and Clear.
    - Delete with a confirmation.
    - Elixir flash msgids, including `"This is the only admin. Promote another user to admin first."` and `"You cannot delete your own account"`.
  - `/admin/api-keys`:
    - The admin's own keys, with state badge (Active/Revoked/Expired), scope label (`"Library API"`/`"Player API"`), created, last used and expires.
    - Create form: name and expiry `never|30|90|365`. The plain key is shown once with `"Copy it now. It is shown only once and cannot be recovered."`.
    - Revoke and delete behind confirmations.
    - When `env_library_key` is true, the note `"Set by LIBRARY_API_KEY. Remove the variable and restart to revoke."`.
- [ ] **Step 1:** Write failing tests:
  - `create_user_shows_generated_password_once`
  - `role_filter_updates_url`
  - `last_admin_demotion_shows_message`
  - `api_key_created_is_shown_once_then_masked`
- [ ] **Step 2:** Write e2e tests:
  - `accounts.spec.ts::admin_creates_user_and_user_can_log_in`: creates `alice` (role user, manual password), logs in as alice in a new context, and does not see the Admin group.
  - `accounts.spec.ts::admin_manages_api_keys`: creates a key, uses it with `request.get('/api/v1/accounts/me', {headers: {'x-api-key': key}})` and gets 200, revokes it, and then gets 401.
- [ ] **Step 3:** Run. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run unit tests, build and e2e. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(web): admin users and API keys pages"`.

### Task 15: Settings: config API and general settings

**Files:**
- Create: `crates/features/settings/src/{config_api.rs,general.rs,api.rs,browser.rs}`, `crates/features/*/src/settings.rs` for the slices that own keys (accounts, library, downloads, streaming, system)
- Test: `crates/features/settings/tests/config_api.rs`

**Interfaces:**
- Consumes: Tasks 1–3.
- Produces:
  - Setting definitions, registered by the owning slice's `settings()`. The kernel defs live in `mydia-http`.

    | key | env | kind | slice |
    |---|---|---|---|
    | `server.port` | PORT | Int | kernel |
    | `server.host` | HOST | String | kernel |
    | `server.url_scheme` | URL_SCHEME | String | kernel |
    | `server.url_host` | URL_HOST, PHX_HOST | String | kernel |
    | `database.path` | DATABASE_PATH | String, `editable: false` | kernel |
    | `database.pool_size` | POOL_SIZE | Int, `editable: false` | kernel |
    | `auth.local_enabled` | LOCAL_AUTH_ENABLED | Bool | accounts |
    | `auth.oidc_enabled` | OIDC_ENABLED | Bool | accounts |
    | `auth.oidc_link_by_email` | OIDC_LINK_BY_EMAIL | Bool | accounts |
    | `auth.oidc_default_role` | OIDC_DEFAULT_ROLE | Select `guest readonly user` | accounts |
    | `media.movies_path` | MOVIES_PATH | String | library |
    | `media.tv_path` | TV_PATH | String | library |
    | `media.minimum_availability` | MINIMUM_AVAILABILITY | Select (values from `../mydia` `MinimumAvailabilityLabels.options()`) | library |
    | `library.auto_repair_enabled` | DATABASE_AUTO_REPAIR | Bool | library |
    | `library.auto_repair_threshold` | DATABASE_AUTO_REPAIR_THRESHOLD | Int | library |
    | `downloads.monitor_interval_minutes` | DOWNLOAD_MONITOR_INTERVAL_MINUTES | Int | downloads |
    | `downloads.min_seeders` | AUTO_SEARCH_MIN_SEEDERS | Int, placeholder `"0"` | downloads |
    | `streaming.max_transcode_height` | MAX_TRANSCODE_HEIGHT | Int, placeholder "no limit" | streaming |
    | `crash_reporting.enabled` | CRASH_REPORTING_ENABLED | Bool, the database wins over env | system |
    | `feedback.enabled` | (none) | Bool | system |
    | `update_check.enabled` | UPDATE_CHECK_ENABLED (confirm in `Mydia.UpdateCheck.env_var/0`) | Bool | system |
    | `ui.default_locale` | DEFAULT_UI_LANGUAGE | Select of locales | settings |

    Defaults are copied from `../mydia/lib/mydia/config/schema*.ex` for each key. Display categories map to stored categories as in Elixir: Server→server, Database→general, Authentication→auth, Media→media, Downloads→downloads, Streaming→streaming, Crash Reporting→crash_reporting, Feedback→feedback, Updates→general, Library→library.
  - `Settings` service:
    - `upsert(key, raw, actor) -> Result<Resolved, SettingsError>` validates with `parse_value`. Env-controlled keys get the error `"<key>: set via the <ENV> environment variable, not the database"`. A value equal to the currently resolved one is a no-op. Afterwards it calls `ConfigHandle::reload` and publishes `settings::ConfigReloaded` (topic `settings.config_reloaded`, audience `MinRole(Admin)`).
    - `delete_override(key)`
    - `invalid_rows() -> Vec<{id, key, reason}>` lists only registered keys whose stored value fails `parse_value`. Unregistered keys are never listed.
    - `delete_invalid(id)`
  - REST `/api/v1/settings` (`AdminUser`):
    - `GET /general` → `{categories: [{name, rows: [{key, kind, options?, value, source, editable, secret, placeholder?}]}], invalid: [...]}`. `editable` is `def.editable && source != Env`, except `crash_reporting.enabled`, which is always editable. Secret values are masked as `"••••••••"`.
    - `PUT /general/{key} {value}`
    - `DELETE /invalid/{id}`
  - Legacy routes (exact Elixir shapes, `AdminUser`), ported from `config_controller.ex`:
    - `GET /api/v1/config` → `{"data":[{key, source, category, description, updated_at, value}]}`, for registered keys, sorted by key.
    - `GET /api/v1/config/{key}` → `{"data":{key, source, default_value, category, description, updated_at, updated_by_id, value}}`, always 200.
    - `PUT /api/v1/config/{key} {value, description?}`: 422 `{"error":"Validation failed","details":{"value":["can't be blank"]}}`; 403 for env-controlled keys with the Elixir message; 200 `{"message":"Configuration setting created successfully"|"...updated successfully","data":{...}}`. An unregistered key is 422 `{"error":"Validation failed","details":{"key":["is not a known configuration key"]}}` (notes: Phase 5 completes the registry).
    - `DELETE /api/v1/config/{key}`: 404 `{"error":"No database override exists for this setting"}`; 200 `{message:"Database override removed, setting will use YAML config or default", key, new_value, new_source:"yaml_or_default"}`. `new_value` is the value after reload, a deliberate fix of Elixir's stale value, recorded in ledger notes.
    - `POST /api/v1/config/test-connection` → 501 with the Elixir body.
    - The `cardigann.engine` and `remote_access.relay_urls` special cases are out of scope: those keys are unregistered.
  - Browser routes (`AdminUser`):
    - `GET /admin/config?tab=`: 301 by the Elixir tab map (clients, indexers, quality, library→`/admin/library-paths`, media_servers, remote_access, general→`/admin/settings`, anything else→`/admin/quality`).
    - `GET /admin/config/{*slug}`: 301 to `/admin/<slug>` when `<slug>` is one of the admin page paths in the parity inventory, otherwise 404.
- [ ] **Step 1:** Write failing tests:
  - `general_lists_categories_with_sources`: env `PORT=4123` gives source env, not editable
  - `put_rejects_env_controlled_key_with_elixir_message`
  - `put_reloads_config`: `PUT auth.local_enabled=false`, then `GET /api/v1/accounts/bootstrap` shows `local_enabled: false`
  - `unknown_elixir_rows_are_left_alone`: insert `vpn.provider` and `vpn.something_new` rows; neither is in `invalid`, both remain after any API call, and both reach `Config::overlay_rows`
  - `invalid_registered_row_is_listed_and_deletable`: `server.port = "abc"`
  - `legacy_config_get_put_delete_shapes`
  - `test_connection_is_501`
  - `admin_config_redirects`
  - `non_admin_is_403`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run; `pnpm -C web gen:api`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(settings): general settings, config API port, settings registry definitions"`.

### Task 16: Settings: library paths

**Files:**
- Create: `crates/features/settings/src/library_paths.rs`
- Modify: `crates/features/settings/Cargo.toml` (depend on `mydia-library`), `crates/features/library/src/lib.rs` (`files_reachable_under`)
- Test: `crates/features/settings/tests/library_paths.rs`

**Interfaces:**
- Consumes: `mydia_library::Library::files_reachable_under(&self, library_path_id: Uuid, new_root: &Path, sample: usize) -> Result<(checked, found), LibraryError>`. It samples up to `sample` `media_files` with a `relative_path` and checks `new_root.join(relative_path).exists()`.
- Produces:
  - `LibraryPaths` service:
    - `list() -> Vec<LibraryPathView>`: DB rows with `disabled = false`, ordered `monitored desc, path asc`, merged with runtime paths. Runtime paths come from env `LIBRARY_PATH_<N>_{PATH,NAME,TYPE,MONITORED,SCAN_INTERVAL,AUTO_ORGANIZE,CATEGORY_PATHS,DEFAULT_FOR_MOVIES,DEFAULT_FOR_SERIES}` and YAML `library_paths`, plus `media.movies_path`/`media.tv_path` as synthetic `runtime::library_path::<path>` entries. The DB row wins on an equal `path`. Runtime entries have `read_only: true`.
    - `create(LibraryPathInput)`, `update(id, LibraryPathInput)`, `delete(id)`, `set_default(id, Kind::{Movies, Series})`, `exists(id)`.
  - Validation (Elixir `library_path.ex`):
    - `path` and `type` are required; `type` is one of `movies|series|mixed`.
    - `name` is trimmed, blank becomes NULL, max 60.
    - `scan_interval` is NULL or >= 900; the UI offers NULL, 900, 3600, 21600, 43200, 86400.
    - `tv_metadata_source` is `tvdb|tmdb`.
    - `category_paths` keys are categories, otherwise `"contains invalid category keys: ..."`.
    - On the filesystem: `"path cannot be blank"`, `"directory does not exist"`, `"path is not a directory"`, `"directory is not accessible (permission denied)"`. An `s3://` path is accepted only if it names an existing `storage_backends` row (`mydia_library::Library::storage_backend_exists(name)`), otherwise `"unknown storage backend <name>"`.
    - Changing `path` with files: `"Files not accessible at new location. Checked N files, M found. Ensure files have been moved to the new location before updating the path."` unless all sampled files exist.
    - Duplicate path: `"has already been taken"`.
    - Defaults: `set_default` clears the other row in one `write_txn`. An incompatible type gives `"Library type cannot serve as default for that kind"`.
    - Runtime entries refuse edit and delete with `"Cannot edit environment-configured libraries"` / `"Cannot delete environment-configured libraries"`.
  - Each change publishes `settings::LibraryPathsChanged {}` (topic `settings.library_paths_changed`, audience `Everyone`).
  - REST `/api/v1/settings/library-paths`: `GET` (`CurrentUser`, which the listing filter needs); `POST`, `PATCH /{id}`, `DELETE /{id}`, `POST /{id}/default {kind}` (`AdminUser`).
- [ ] **Step 1:** Write failing tests:
  - `create_validates_like_elixir` (each message)
  - `list_merges_env_paths_and_db_wins_on_path`
  - `env_paths_are_read_only`
  - `set_default_moves_flag_atomically`
  - `path_change_refused_when_files_missing`
  - `delete_cascades_files_and_nulls_items` (on both backends, through the foreign keys)
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run; `pnpm -C web gen:api`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(settings): library paths service and API"`.

### Task 17: SPA settings and library paths pages

**Files:**
- Create: `web/src/features/settings/{routes.tsx,SettingsPage.tsx,LibraryPathsPage.tsx,*.test.tsx}`, `web/e2e/settings.spec.ts`

**Interfaces:**
- Consumes: Tasks 15 and 16.
- Produces:
  - `/admin/settings`:
    - The invalid-settings alert with Remove.
    - A Language section with the default UI language select.
    - One card per category. Editable booleans are toggles; non-editable booleans are an Enabled/Disabled badge; selects; text inputs saved on blur. "Not set" for empty read-only values; masked secrets.
    - Source badges ENV/DB/YAML/Default and the legend.
    - Flash `"Setting updated successfully"`.
    - Live update on `settings.config_reloaded`.
  - `/admin/library-paths`:
    - A list showing name, path, type, monitored, default badges and an env lock badge. Edit and Delete are disabled with a tooltip for read-only entries.
    - A create/edit modal with the fields from Task 16, where `scan_interval` is a select.
    - Delete with the confirmation `"Delete library %{name}?"`.
    - Live update on `settings.library_paths_changed`.
- [ ] **Step 1:** Write failing tests:
  - `env_setting_renders_read_only_with_env_badge`
  - `toggle_saves_and_shows_flash`
  - `library_path_form_shows_server_errors`
  - `env_library_path_actions_disabled`
- [ ] **Step 2:** Write e2e tests:
  - `settings.spec.ts::admin_toggles_a_setting`
  - `settings.spec.ts::admin_manages_library_paths`: creates a path at a temp dir made by the test via `fs.mkdtempSync`, edits its name, makes it the movies default, then deletes it.
- [ ] **Step 3:** Run. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run unit tests, build and e2e. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(web): settings and library paths pages"`.

### Task 18: Library listing and restrictions

**Files:**
- Create: `crates/features/library/src/{scope.rs,hooks.rs,listing/mod.rs,listing/sort.rs,listing/status.rs,api.rs}`, `crates/features/downloads/src/activity.rs`
- Modify: `crates/features/downloads/{Cargo.toml,src/lib.rs}` (depend on `mydia-library`; implement and `provide` the hook)
- Test: `crates/features/library/tests/listing.rs`, `crates/features/downloads/tests/activity.rs`

**Interfaces:**
- Produces:
  - `mydia_library::scope::restrict(select, &Principal)`: a sea-query condition on `media_items`.
    - `category IN allowed` (a NULL category is excluded).
    - `content_rating_age IS NOT NULL AND content_rating_age <= max`.
    - The two are combined with AND. Admins and unrestricted principals get no condition.
    - Episodes are restricted through a join on their show.
  - `mydia_library::hooks::DownloadActivity` (`#[async_trait]`, `Send + Sync`) with two methods. When no hook is registered, both return empty sets.
    - `async fn active(&self, media_item_ids: &[Uuid]) -> Result<ActiveDownloads, String>` returns `ActiveDownloads { items: HashSet<Uuid>, episodes: HashSet<Uuid> }` for the listing. "Active" means `completed_at IS NULL AND error_message IS NULL`.
    - `async fn in_flight_episodes(&self, episode_ids: &[Uuid]) -> Result<HashSet<Uuid>, String>` is for the calendar. "In flight" means `imported_at`, `error_message`, `removal_requested_at` and `client_removed_at` are all NULL, and either `import_failed_at` is NULL or `import_next_retry_at` is set.
  - `mydia_downloads::DownloadsActivity` implements it over `downloads` and is registered in `DownloadsFeature::provide`.
  - `Library::listing(&self, p: &Principal, q: ListingQuery) -> Result<ListingPage, LibraryError>`
    - `ListingQuery { kind: Movie|TvShow, q, library_path_id, progress: Option<Status>, monitored, quality: Option<"720p"|"1080p"|"2160p">, sort: SortKey, offset, limit (1..=1000, default 50) }`
    - `ListingPage { rows: Vec<LibraryRow>, total, total_size, letter_offsets: BTreeMap<String, usize>, description_match_start: Option<usize> }`
    - `LibraryRow { id, title, original_title, year, category, monitored, content_rating, show_status, poster_path, status, resolutions, total_size, episode_count: Option<{downloaded, expected}>, last_air_date, next_air_date, added_at }`
  - Algorithm (port `library_listing.ex`, `availability_status.ex`, `sort_title.ex`; SQL filters, in-memory search, quality, progress and sort exactly as Elixir does):
    - The `library_path_id` filter matches items with a version file (`trashed_at IS NULL AND extra_kind IS NULL`) in that library directly or via `media_file_episodes`, plus items with no files whose `library_path_id` equals it.
    - Search is case-insensitive over title, original_title and year (the title group first), then `metadata.overview` (the description group, whose start is `description_match_start`).
    - Sort keys are the 16 Elixir keys. Title key: `(initial == '#' ? 0 : 1, fold(strip_article(title)), fold(title), id)`; `strip_article` removes one leading `the|a|an` plus whitespace; `fold` removes accents (unicode-normalization NFD with combining marks dropped) and lowercases. A nil year counts as 0. Rating is `metadata.vote_average` or 0. Items with no files sort last by size. A nil `last_aired` is 1970-01-01; a nil `next_aired` is 2999-12-31.
    - Status uses `p.today(clock.now())`, the movie/series rules from the Elixir survey, and the download hook.
    - `letter_offsets` is computed only for title sorts without `q`.
  - `Library::counts(p) -> { movies, tv_shows }`
  - REST `/api/v1/library` (`CurrentUser`): `GET /items` (query params with the Elixir names `q`, `library`, `progress`, `monitored`, `quality`, `sort`, plus `type`, `offset`, `limit`), `GET /counts`.
- [ ] **Step 1:** Write a fixture builder in `tests/common/mod.rs`, `Fixture::insert_movie(...)` / `insert_show(...)`. It writes media_items, episodes, media_files and media_file_episodes with Elixir encodings.
- [ ] **Step 2:** Write failing tests:
  - `filters_by_type_and_monitored`
  - `library_filter_includes_episode_files_and_fileless_targeted_items`
  - `search_title_group_before_overview_group`
  - `title_sort_ignores_leading_article_and_accents`
  - `size_sort_puts_fileless_last_both_directions`
  - `series_status_counts_monitored_episodes_only_when_any`
  - `movie_upcoming_when_release_date_after_today_in_user_tz`
  - `downloading_status_comes_from_hook` (register a fake hook)
  - `restricted_user_listing_hides_disallowed_category_null_category_and_unrated`
  - `restricted_user_counts_match_listing`
  - `letter_offsets_point_at_first_row_of_each_letter`
  - in downloads: `active_downloads_exclude_completed_and_failed`, `in_flight_excludes_imported_removed_and_failed_without_retry`
- [ ] **Step 3:** Run `cargo nextest run -p mydia-library -p mydia-downloads`. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run; `pnpm -C web gen:api`. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(library): listing with Elixir filters, sort and status; scope restrictions; download activity hook"`.

### Task 19: Media detail, basic edits, `/api/v1/media/:id`

**Files:**
- Create: `crates/features/library/src/{detail.rs,edits.rs,legacy.rs}`, `crates/kernel/events/src/activity.rs`
- Test: `crates/features/library/tests/detail.rs`

**Interfaces:**
- Consumes: `scope::restrict` (Task 18).
- Produces:
  - `mydia_events::activity::ActivityRecord { category, kind, actor_type: Option<String>, actor_id: Option<String>, resource_type: Option<String>, resource_id: Option<Uuid>, severity: "info"|"warning"|"error", metadata: serde_json::Value }`, with TOPIC `"activity.record"` and audience `Nobody`.
  - `Library::detail(p, id) -> Result<MediaDetail, LibraryError>`, `NotFound` when outside scope.
    - `MediaDetail` covers the item fields plus the parsed metadata the page shows: overview, genres (strings, or objects with `name`), runtime, vote_average, release_date/first_air_date, content_rating, status, cast top 6, crew filtered to Director/Writer/Screenplay/Executive Producer/Producer top 6, YouTube videos, backdrop_path, poster_path, and tmdb/tvdb/imdb ids.
    - `seasons: [{season_number, episodes: [{id, episode_number, title, air_date, monitored, status: downloaded|tba|upcoming|downloading|missing, still_path, overview, files}], available, total, size}]`, seasons descending and episodes descending.
    - `files: [{id, path, size, resolution, codec, hdr_format, audio_codec, extra_kind}]` for `trashed_at IS NULL`.
  - Edits (each requires `p.can_edit_media()`, otherwise `Forbidden`; restricted items give `NotFound`), each in a `write_txn`:
    - `set_monitored(p, id, bool)`
    - `set_monitor_new_seasons(p, id, "all"|"none")`
    - `set_category(p, id, category)`, which sets `category_override = true`
    - `reset_category(p, id)`, which sets `category_override = false` and leaves `category` unchanged; reclassification is Phase 3, recorded in notes
    - `set_episode_monitored(p, episode_id, bool)`
    - `set_season_monitored(p, id, season, bool)`
    - `apply_episode_monitoring(p, id, preset: all|missing|existing|future|none)`, ported from Elixir `Media.Monitoring`
    - `set_items_monitored(p, ids, bool)` (batch)
  - Every item edit that changes a field in Elixir's `@audited_media_item_fields` publishes an `ActivityRecord`:
    - category `media`, kind `media_item.updated`, actor `user`/`<uuid>`, resource `media_item`/`<id>`;
    - `metadata {title, media_type, reason: "Updated", changes: {field: [old, new]}}` in the serialisation `events.ex` `serialize_change_value` uses (read it and match).
  - It also publishes `library::ItemUpdated { id }` (topic `library.item_updated`, audience `Everyone`).
  - REST `/api/v1/library`:
    - `GET /items/{id}`
    - `PATCH /items/{id} {monitored?, monitor_new_seasons?, category?}`
    - `POST /items/{id}/category/reset`
    - `PATCH /episodes/{id} {monitored}`
    - `POST /items/{id}/seasons/{n}/monitoring {monitored}`
    - `POST /items/{id}/episode-monitoring {preset}`
    - `POST /items/batch/monitored {ids, monitored}`
  - Legacy `GET /api/v1/media/{id}` (`CurrentUser`) has the exact shape of `media_controller.ex:336-383`: `{"data":{id,title,type,year,tmdb_id,tvdb_id,overview,poster_url,backdrop_url,genres,runtime,status,monitored,library_path_id,quality_profile_id,inserted_at,updated_at,episodes:[...]}}`, with full TMDB URLs. A missing or restricted item gives 404 `{"error":"Media item not found"}`.
- [ ] **Step 1:** Write failing tests:
  - `detail_groups_seasons_desc_and_episode_status`
  - `restricted_user_detail_is_not_found`
  - `guest_cannot_edit`
  - `restricted_user_cannot_edit_hidden_episode`
  - `monitor_edit_publishes_activity_record_with_changes`
  - `apply_episode_monitoring_presets_match_elixir`: one case per preset over a show with past/future, with/without file episodes
  - `legacy_media_show_shape_matches_elixir`: a golden JSON written from `media_controller.ex` by hand, compared after sorting keys
  - `legacy_media_show_404_body`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run; `pnpm -C web gen:api`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(library): media detail, basic monitoring edits with audit events, /api/v1/media/:id"`.

### Task 20: Calendar, ICS feed, home widgets

**Files:**
- Create: `crates/features/library/src/{calendar.rs,ics.rs,home.rs}`
- Test: `crates/features/library/tests/{calendar.rs,home.rs}`

**Interfaces:**
- Produces:
  - `Library::calendar(p, from: NaiveDate, to: NaiveDate, kind: All|Movie|TvShow, monitored_only: bool) -> Vec<CalendarEntry>`, ported from `media/calendar.ex:149-214`.
    - Episodes are joined to their show and restricted. `has_files` is a version file via `episode_id` or `media_file_episodes`.
    - `has_downloads` comes from `DownloadActivity::in_flight_episodes`, defined in Task 18.
    - Movies match `metadata.release_date` between the dates through `mydia_db::dialect::json_text`.
    - Status: file → downloaded; `air_date > today` → upcoming; download → downloading; otherwise missing.
    - Sorted by `(air_date, media_item_title, season_number, episode_number)`.
    - `CalendarEntry` has the Elixir struct fields.
  - `Library::calendar_missing(p)`: `today-30 .. today-1`, monitored, `missing`, capped at 200. Only callers that can edit media get it; others get an empty list.
  - Browser route `GET /calendar/feed/{token}`:
    - resolves the principal via `Authenticator::calendar_feed`;
    - range: `today-30 .. today+180` in the user's time zone, `kind All`, monitored only;
    - 200 `text/calendar; charset=utf-8` with `cache-control: private, max-age=900`;
    - body per `lib/mydia_web/calendar/ics.ex`: `UID mydia-<type>-<id>@<url_host>`, all-day `DTSTART;VALUE=DATE`/`DTEND`, `SUMMARY "Show · S01E02 · Title"`, `DESCRIPTION` status label, `URL <origin>/media/<id>`, `TRANSP:TRANSPARENT`, CRLF line endings, 75-octet folding;
    - an invalid token is an empty 404, and rate-limited is 429.
  - `Library::home(p) -> Home { recently_added, recently_added_movies, recently_added_tv, stats: {movies, tv_shows, movies_added_7d, tv_shows_added_7d, downloaded_episodes}, episodes_recent, episodes_upcoming }`:
    - `recently_added` follows `RecentlyAdded.list_recent`: since now-30 d, limit 20, each slot is the earliest `media_files.inserted_at` (trashed included), the item timestamp is the max of its slots, and `new_episode_count` and `latest_episode` are included;
    - the episodes lists cover `today-7..today` and `today..today+7`, filtered on the show's monitored flag, capped at 10 each;
    - everything is restricted.
  - REST `/api/v1/library`: `GET /calendar?from=&to=&type=&monitored=` (range at most 62 days, otherwise 422), `GET /calendar/missing`, `GET /home`.
- [ ] **Step 1:** Write failing tests:
  - `calendar_includes_multi_episode_file_coverage`
  - `calendar_movies_by_release_date_json`
  - `calendar_sort_order`
  - `restricted_user_calendar_and_feed_hide_items`
  - `ics_matches_golden_file` (fixture `tests/fixtures/feed.ics`, written from `ics.ex` by hand)
  - `feed_bad_token_404_then_429`
  - `home_recently_added_groups_episodes_by_show`
  - `restricted_user_home_hides_items`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run; `pnpm -C web gen:api`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(library): calendar, ICS feed and home widgets"`.

### Task 21: SPA movies and TV listing pages

**Files:**
- Create: `web/src/features/library/{routes.tsx,ListingPage.tsx,PosterCard.tsx,ListRow.tsx,listingParams.ts,*.test.ts(x)}`, `web/e2e/fixtures/library.sql`, `web/e2e/seed.ts`, `web/e2e/library.spec.ts`

**Interfaces:**
- Consumes: Task 18.
- Produces:
  - `/movies` and `/tv`, sharing `ListingPage({ kind })`.
  - URL params (names and defaults from Elixir `listing_params.ex`): `q`, `library` (only offered when 2 or more compatible library paths exist), `progress`, `monitored`, `quality`, `sort` (default `title_asc`; the last six keys only on `/tv`), `letter`, `shown` (50..1000).
  - Filters and sort persist in preferences `library_listing.{movies|tv_shows}` and are restored when the URL sets none, as in `library_listing_state.ex`.
  - Infinite scroll in pages of 50, and an A–Z jump that uses `letter_offsets`.
  - Grid and list views.
  - Card fields are controlled by the `poster_fields` preference (default `playback quality status category year episodes`; `playback` renders nothing until Phase 2).
  - The monitored toggle (users who can edit) and batch select with monitor/unmonitor.
  - The header shows the summed size.
  - A click navigates to `/movies/:id` or `/tv/:id`.
  - Live update on `library.item_updated`.
  - `web/e2e/seed.ts` is a Playwright project `seed` that depends on `setup`; the `app` project now depends on `seed`. It executes `fixtures/library.sql` against `MYDIA_E2E_DB` with Node's built-in `node:sqlite`. The fixture covers 3 movies (one anime with rating `TV-MA`, one with no category), 2 shows with seasons and episodes (one airing next week), and files for some of them.
- [ ] **Step 1:** Write failing Vitest tests:
  - `parses_and_serializes_params_omitting_defaults`
  - `restores_saved_filters_when_url_empty`
  - `tv_only_sort_keys_hidden_on_movies`
- [ ] **Step 2:** Write e2e tests:
  - `library.spec.ts::browse_movies_search_sort_and_open_detail`
  - `library.spec.ts::restricted_user_sees_only_allowed_categories`: the admin restricts alice to `movie` through the API, and alice's `/movies` hides the anime and uncategorised titles.
- [ ] **Step 3:** Run. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run unit tests, build and e2e. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(web): movies and TV listing pages"`.

### Task 22: SPA media detail page

**Files:**
- Create: `web/src/features/library/{DetailPage.tsx,SeasonList.tsx,DetailPage.test.tsx}`; extend `web/e2e/library.spec.ts`

**Interfaces:**
- Consumes: Task 19.
- Produces `/media/:id`, `/movies/:id` and `/tv/:id`. They are the same page; the type is not checked, as in Elixir.
  - Backdrop, poster, title, original title when different, release date or year, rating badge, `"x/10"`, runtime `"Xh Ym"`, status, category badge with an editor (set/reset), genres, external links (TMDB/TVDB/IMDb URL formats from the survey), overview, cast, crew and trailers.
  - Seasons as collapsible groups. The default expanded season is the highest season number. Phase 2 switches it to the next episode's season, as Elixir does. Seasons with more than 50 episodes are chunked by 50.
  - Episode rows with status badge, monitored toggle and files.
  - Season monitor/unmonitor and the episode-monitoring preset menu.
  - Item monitored toggle and the monitor-new-seasons toggle.
  - Files section.
  - Edit controls are hidden unless the user can edit media.
  - A 404 renders the NotFound page.
- [ ] **Step 1:** Write failing tests:
  - `renders_seasons_desc_with_chunks_over_50`
  - `monitor_toggle_calls_api_and_updates`
  - `edit_controls_hidden_for_readonly`
- [ ] **Step 2:** Write the e2e test `library.spec.ts::toggle_episode_monitoring_and_see_activity`: toggles a show's monitored flag, then `/activity` shows a "media_item.updated" row. That part fails until Task 25, so mark it `test.fixme` here and remove the fixme in Task 25.
- [ ] **Step 3:** Run. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run unit tests, build and e2e. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(web): media detail page with monitoring edits"`.

### Task 23: SPA calendar and home pages

**Files:**
- Create: `web/src/features/library/{CalendarPage.tsx,HomePage.tsx,calendarRange.ts,*.test.ts(x)}`; extend `web/e2e/library.spec.ts`; remove the Phase 0 health page from `/` (move it to `system` routes as `/admin/status` in Task 25)

**Interfaces:**
- Consumes: Task 20; `GET/POST/DELETE /me/calendar-feed` (Task 9).
- Produces:
  - `/calendar`:
    - URL params `view=agenda|week|month` (default agenda), `date` (ISO, default today in the user's time zone), `type=all|movie|tv_show`, `monitored=1`, and `days` (agenda length, a multiple of 14 in 14..56).
    - `calendarRange(view, date, days, weekStart)` returns `{from, to}`: agenda is `date..date+days-1`; week is the week containing `date`, starting Monday or Sunday per the `week_start` preference (`auto` follows the locale's `Intl.Locale.weekInfo.firstDay`, falling back to Monday); month is the month padded to whole weeks.
    - Prev/next step ±14 days, ±7 days and ±1 month respectively.
    - The missing panel appears in agenda view for editors only.
    - A feed panel offers generate, regenerate (shows the URL once) and disable.
  - `/`: the widgets from Task 20, in the order of the user's `home_widgets` preference restricted to the Phase 1 widgets, using Elixir's default order. Widgets that are not ported are skipped silently.
- [ ] **Step 1:** Write failing tests:
  - `agenda_range_and_steps`
  - `week_range_respects_week_start`
  - `month_range_pads_to_weeks`
  - `home_renders_recently_added_with_new_episode_badge`
- [ ] **Step 2:** Write e2e tests:
  - `library.spec.ts::calendar_shows_upcoming_episode`
  - `library.spec.ts::home_shows_recently_added`
- [ ] **Step 3:** Run. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run unit tests, build and e2e. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(web): calendar and home pages"`.

### Task 24: System: activity recorder, feed, status, health, admin redirect

**Files:**
- Create: `crates/features/system/src/{recorder.rs,activity.rs,visibility.rs,status.rs,api.rs,browser.rs,settings.rs}`
- Test: `crates/features/system/tests/{activity.rs,status.rs}`

**Interfaces:**
- Consumes: `ActivityRecord` (Task 19), Task 2 hooks.
- Produces:
  - `SystemFeature::start` spawns the recorder. It subscribes to `ActivityRecord` and inserts rows into `events`, batching up to 100 rows or 200 ms. After the insert it publishes `system::ActivityCreated { event: ActivityView }` (topic `activity.created`) with an audience from `visibility.rs`:
    - guest-visible types (`media_item.added`, `media_item.removed`) → `Everyone`;
    - the actor's own `playback.started|finished|unwatched` → `UserOrMinRole(actor, Readonly)`;
    - everything else → `MinRole(Readonly)`.
    - Validation as Elixir `event.ex`: category `^[a-z_]+$`; type `^[a-z_]+\.[a-z_]+$` and in the known-types list from `presentation.ex:49-357`, copied as a const array. An invalid record is logged and dropped.
  - `System::activity(p, ActivityQuery { category: all|media|downloads|requests|search|system|playback|plugin|errors, date: today|yesterday|week|month|all, offset }) -> { items: Vec<ActivityView>, has_more }`
    - page size 50, `limit 51`, ordered `inserted_at desc, id desc`;
    - `errors` filters severity `error`;
    - `plugin.http_request` and `smart_space.run` are always excluded;
    - `today`/`yesterday` are local days in the principal's time zone; `week` = now-7 d; `month` = now-30 d;
    - visibility as Elixir `visibility.ex`; guests see the chips `media` and `playback` only.
  - `ActivityView { id, category, type, actor_type, actor_id, actor_label, resource_type, resource_id, severity, metadata, inserted_at }`. The SPA renders the title and icon from type, using the Elixir presentation table copied to the SPA in Task 25.
  - `System::status(&Db, &ConfigHandle) -> Status`:
    - `database`: `{adapter: "sqlite"|"postgres", path?, hostname?, port?, database?, size_bytes, healthy}` (SQLite file size; Postgres `pg_database_size`, run only inside `mydia-db` dialect helpers: add `dialect::database_size(&Db)`);
    - `system: {app_version, memory_used_bytes (from /proc/self/statm where available, else null), uptime_seconds}`;
    - `counts: {download_clients: null, indexers: null}`. These are filled in Phase 4. The SPA takes the library path count from `GET /api/v1/settings/library-paths`; `system` must not depend on `settings`.
  - REST `/api/v1/system`: `GET /activity` (`CurrentUser`), `GET /status` (`AdminUser`).
  - Browser routes:
    - `GET /health` → 200 `{"status":"ok","service":"mydia","version":<CARGO_PKG_VERSION>,"dev_mode":cfg!(debug_assertions),"timestamp":<ISO8601 UTC>}`;
    - `GET /admin`: admin 301 to `/admin/status`, other authenticated users 302 to `/`, anonymous 302 to `/auth/login`.
  - `SystemFeature::settings()` returns its rows from the Task 15 table.
- [ ] **Step 1:** Write failing tests:
  - `recorder_persists_records_with_elixir_encoding`: the metadata is JSON TEXT on SQLite and the timestamps are `...Z`
  - `invalid_record_type_is_dropped`
  - `activity_pagination_has_more`
  - `guest_sees_only_added_removed_and_own_playback`
  - `today_filter_uses_principal_time_zone`
  - `errors_category_filters_severity`
  - `status_reports_backend`
  - `health_shape`
  - `admin_redirects_by_role`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run; `pnpm -C web gen:api`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(system): activity recorder and feed, status, /health, /admin redirect"`.

### Task 25: SPA activity and status pages

**Files:**
- Create: `web/src/features/system/{ActivityPage.tsx,StatusPage.tsx,presentation.ts,*.test.tsx}`, `web/e2e/system.spec.ts`
- Modify: `web/src/features/system/routes.tsx` (drop the Phase 0 `HealthPage` route at `/`; keep its test or fold the health check into the status page), `web/e2e/smoke.spec.ts` (it now goes through setup), `web/e2e/library.spec.ts` (remove `test.fixme`)

**Interfaces:**
- Consumes: Task 24.
- Produces:
  - `/activity`:
    - category chips and a date filter, stored in the URL as `category` and `date`;
    - Load more;
    - rows with icon, `"title: detail"`, actor label, relative time, category badge, and a severity badge when not info;
    - expandable details for `media_item.updated` (`changes`);
    - live insert on `activity.created` when the row matches the filters.
    - `presentation.ts` is the Elixir `{icon, color, title}` table as data, with titles as msgids.
  - `/admin/status`:
    - System (version, memory, uptime), Database (backend, location, size, health badge), and Configuration counts;
    - refreshes every 5 s.
- [ ] **Step 1:** Write failing tests:
  - `activity_filters_update_url_and_query`
  - `live_event_prepended_when_matching_filters`
  - `status_renders_database_health`
- [ ] **Step 2:** Write e2e tests:
  - `system.spec.ts::activity_lists_media_update`
  - `system.spec.ts::status_page_shows_database`
  - `system.spec.ts::non_admin_redirected_from_admin_pages`
- [ ] **Step 3:** Run. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run unit tests, build and the full e2e suite. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(web): activity and status pages"`.

### Task 26: Differential replay for `/api/v1`

**Files:**
- Create: `parity/src/replay.rs`, `parity/replay/v1.toml`, `scripts/replay.sh`
- Modify: `parity/src/main.rs`
- Test: `parity/tests/replay.rs`

**Interfaces:**
- Produces:
  - `parity replay --left <url> --right <url> --requests parity/replay/v1.toml [--api-key-env MYDIA_REPLAY_API_KEY]`. It sends each request to both servers with `x-api-key` and compares status and normalized JSON. It prints a unified diff per mismatch and exits non-zero on any mismatch.
  - Request file entries: `[[request]] name, method, path, body? (JSON), ignore = ["$.data[*].updated_at", ...], sort_arrays_by? = { "$.data" = "key" }`.
  - Normalization: drop the ignored paths (a small JSONPath subset: `$`, `.field`, `[*]`), sort the arrays named in `sort_arrays_by`, and canonicalize key order.
  - `v1.toml` covers:
    - `GET /api/v1/config`
    - `GET /api/v1/config/server.port`
    - `PUT` then `DELETE /api/v1/config/media.minimum_availability`, run against separate DB copies, so each server gets its own copy
    - `GET /api/v1/media/<id>` for one movie and one show id (placeholders `{movie_id}` and `{show_id}`, filled from `--var`)
    - `GET /api/v1/media/<missing uuid>`
    - `GET /health` (ignore `$.timestamp`, `$.version`, `$.dev_mode`)
    - an unauthenticated `GET /api/v1/config` (no key)
  - `scripts/replay.sh <elixir-db-copy> <port-left> <port-right>` documents and automates the procedure:
    1. copy the DB twice;
    2. start Elixir mydia (`cd ../mydia && mix phx.server`, env pointing at copy 1) and `mydia serve` (copy 2);
    3. create one API key in the DB beforehand through Elixir's `mix run -e`;
    4. run `parity replay`.
- [ ] **Step 1:** Write failing tests with two in-process axum servers:
  - `identical_responses_pass`
  - `ignored_paths_do_not_count`
  - `array_sort_by_key_makes_order_irrelevant`
  - `status_mismatch_fails_with_diff`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run. Expected: PASS. Then run `scripts/replay.sh` against a copy of a real install on SQLite, and again with Postgres (see `scripts/capture-baseline.sh` for the container setup). Fix mismatches in the Rust handlers, or add an `ignore` with a comment naming the documented deviation (Task 15 `DELETE` `new_value`).
- [ ] **Step 5:** Commit: `git commit -m "feat(parity): differential replay for /api/v1"`.

### Task 27: Ledgers, roadmap, slice docs, exit check

**Files:**
- Modify: `crates/features/{accounts,settings,library,system,downloads}/{PARITY.toml,AGENTS.md}`, `crates/kernel/PARITY.toml`, `docs/plan/roadmap.md`, `docs/plan/parity.md` (generated), `crates/kernel/http/` docs in root `AGENTS.md`

**Interfaces:**
- Consumes: every earlier task's tests as evidence.
- [ ] **Step 1:** Update ledgers:
  - `verified` with evidence for every Phase 1 entry fully covered:
    - pages listed in Scope decisions;
    - accounts routes `GET /auth/login`, `GET /auth/local/login`, `POST /auth/local/login`, `GET /auth/logout`, `GET /auth/auto-login`, `GET /preferences`, `POST /auth/login/totp`, `GET /auth/login/totp`;
    - settings routes;
    - `route:GET /api/v1/media/:id`, `route:GET /calendar/feed/:token`, `route:GET /health`, `route:GET /admin`;
    - tables `users`, `api_keys`, `user_preferences`, `user_access_restrictions`, `calendar_feed_tokens`, `config_settings`, `library_paths`, `events`;
    - config keys `auth.local_enabled`, `auth.jwt_*` (notes: no reader in Elixir either; mydia-rs reads neither, matching Elixir's hard-coded TTL and drift), `ui.default_locale`, `library_paths.*`, `server.*`.
  - `ported` with `notes` listing the gaps for `/`, `/profile` and `/admin/settings`.
  - Leave `page:/admin/dashboard`, `page:/sections/:id` and `page:/sections/new` as `todo` with a note naming the new phase.
  - Run `cargo run -p mydia-parity -- check --junit target/nextest/ci/junit.xml --junit web/test-results/junit.xml` (after `cargo nextest run --workspace --profile ci` and `pnpm -C web e2e`). Expected: no problems.
- [ ] **Step 2:** Update `docs/plan/roadmap.md`:
  - Phase 1 → **Done** (once Step 4 passes) and Phase 2 → **Current**;
  - move `/admin/dashboard` to Phase 2 (`streaming`) and `/sections/:id`, `/sections/new` and exclusive-section exclusion to Phase 3 (`collections`), each with one line of reason;
  - list the deferred page parts under the phases that will finish them;
  - add "Credentials" and "Sessions" notes under Slice map changes, covering the `mydia_session` cookie and that users re-login after switching servers.
- [ ] **Step 3:** Update each touched slice's `AGENTS.md` (public API, hooks provided or consumed, tests, fixture regeneration). Update root `AGENTS.md` with the auth extractors, CSRF header, `Services`/hooks, SSE topics, the e2e evidence format and `scripts/replay.sh`. Run `cargo run -p mydia-parity -- report`.
- [ ] **Step 4:** Exit check, by hand. On a copy of a real install on SQLite, and on Postgres (with a database migrated by Elixir), start `mydia serve`. Log in with an existing admin, with TOTP if the install uses it. Browse `/movies`, `/tv`, a show's detail page and `/calendar`. Create and delete a user and an API key. Add and remove a library path. Run `scripts/replay.sh` with zero mismatches. Record the date and the database sizes in the roadmap's Phase 1 exit line.
- [ ] **Step 5:** Run `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo nextest run --workspace && pnpm -C web test && pnpm -C web build && pnpm -C web e2e`. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "docs: Phase 1 ledgers verified, roadmap updated"`.

# accounts

Feature slice `accounts` (package `mydia-accounts`), mounted at `/api/v1/accounts`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `accounts`, `auth`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `api_keys`, `calendar_feed_tokens`, `custom_themes`, `user_access_restrictions`, `user_passkeys`, `user_preferences`, `user_recovery_codes`, `users`.

## Public API

`AccountsFeature` implements `mydia_http::Feature`: `routes()`/`openapi()` are the REST API below; `browser_routes()` the Elixir browser routes; `settings()` returns the `auth.*` definitions (`src/settings.rs`); `provide` builds `authn::AccountsAuthenticator` from `server.guardian_secret_key` (raw, untrimmed bytes; an unset key fails boot) and `server.secret_key_base`, and registers it as `Arc<dyn Authenticator>` and as itself (handlers look it up from `Services`); `start` spawns the rate limiter's sweeper and `Accounts::restore_admin`. `entities` and `crypto` are public for this crate's integration tests; other slices must not use them (spec §3.2 rule 2). `AccountsError` (implements `Classify`) is the slice error type: `Invalid { field, message }` (Elixir changeset or flash text), `Conflict`, `NotFound`, `Forbidden`, `Db`, `Settings`, `Hash`. The sign-in error `authn::LoginError` implements `Classify` too (`RateLimited` is `Unavailable`; the HTTP layer answers it with 429).

`Accounts::new(db, clock, events)` is the service (cheap to clone). Handlers call it and hold no logic.

- Users (`src/users.rs`, ports `Accounts`, `User`, `AdminGuard`): `user_count`, `get_user`, `create_user(NewUser)` (Elixir `User.changeset/2` validations and messages; uniqueness is case-sensitive), `create_first_admin` (role forced to admin, non-blank password, `Conflict("setup already completed")` once users exist), `set_role(actor, id, role)` and `delete_user(actor, id)` (admin actor; last-admin guard; self-delete refused; a `RESTRICT` foreign key gives `Conflict("Failed to delete user")`), `set_password`, `change_own_password(id, current, new, confirm)`, `update_profile(id, ProfileUpdate)` (`None` leaves a field, blank clears it), `reset_second_factors`, `list_users(q, role) -> Vec<UserSummary>`, `user_summary(id)`, `record_login`, `restore_admin`. `User`/`UserSummary` never carry credentials. bcrypt runs in `spawn_blocking`.
- Concurrency: the last-admin check reads the admin rows inside `write_txn` with `lock_exclusive()` (`FOR UPDATE` on Postgres, not rendered on SQLite, where `BEGIN IMMEDIATE` serializes writers). `create_first_admin` takes `mydia_db::dialect::lock_table_for_insert(txn, "users")` (Postgres `LOCK TABLE ... IN SHARE ROW EXCLUSIVE MODE`) before counting. `tests/users.rs` races both 12 rounds per backend on a multi-thread runtime; without the locks they fail on Postgres.
- Preferences (`src/prefs.rs`, ports `UserPreference`): `preferences(user_id)` creates the row (`ON CONFLICT (user_id) DO NOTHING`, then re-read) and returns the stored map over `default_preferences()` (`@defaults`). `update_preferences(user_id, delta)` merges under a row lock and validates per `RULES` (Elixir order and `"invalid value for <key>: <value>"`; enums and booleans over the merged map, `radius`/`interface_language`/`time_zone` only when changed); `add_movie_library_path_id`/`add_series_library_path_id` in the delta must exist (`mydia_settings::library_path_exists`; Elixir's `"unknown <key>: <id>"`). Unknown keys are stored untouched. `LOCALES` is `en es pt_BR sr cnr` (Elixir `priv/gettext`). Not yet validated: theme slots, Discover country/services, home widgets, poster fields, library listing, `add_quality_profile_id`, and the library path's type.
- Restrictions (`src/restrictions.rs`, ports `AccessRestriction`): `restrictions`, `set_restrictions(user_id, categories, age)` (`CONTENT_AGES`, `CATEGORIES`; admins refused), `clear_restrictions`. Each change publishes `RestrictionsChanged { user_id }` (topic `accounts.restrictions_changed`, audience `UserOrMinRole(user_id, Admin)`). Elixir's token-cache, HLS-session and shelf side effects belong to later phases.
- Settings (`src/settings.rs`): `auth.local_enabled` (default true), `auth.oidc_enabled` (false), `auth.oidc_link_by_email` (false), `auth.oidc_default_role` (`"guest"`, one of `guest readonly user`). `SettingDef` has no default field, so readers fall back to the `DEFAULT_*` constants. Read them per request (ruling R6).

## Authentication and sign-in (`src/authn.rs`, `src/feed.rs`)

`AccountsAuthenticator` (crate-private) is the kernel `Authenticator` and the sign-in service. The kernel hands it only the winning credential (R11) and enforces CSRF in the extractors (R10).

- Session cookie and bearer: Guardian access JWT -> user -> role, restrictions (none for admins) and `time_zone` (read from the stored preference row without creating it). Expired is `TokenExpired`, bad is `InvalidToken`; a valid token for a deleted user is anonymous. Device-token revocation (remote access) is not checked yet.
- API keys: check-then-record, as Elixir's `ApiAuth` (the IP bucket is checked; only failures are recorded, so concurrent requests with a valid key are never limited); a value not matching `^mydia_ak_[A-Za-z0-9]{32}$` (`api_key::is_well_formed`) is a failure without touching the database. Argon2 verifications are bounded process-wide by a 4-permit semaphore (`ARGON2_CONCURRENCY`; ~256 MiB at production parameters). Candidates are unrevoked, unexpired rows whose `key_prefix` is the key's first 17 characters, then rows with a NULL prefix; Argon2 runs in `spawn_blocking`. Success stamps `last_used_at` and resets the IP bucket; failure is recorded and `InvalidApiKey`.
- Calendar feed (`Accounts::{calendar_feed_enabled, rotate_calendar_feed, revoke_calendar_feed, verify_calendar_feed}`, ports `CalendarFeeds`): 32 random bytes as url-safe base64 (43 chars), lowercase hex SHA-256 stored, one row per user (`ON CONFLICT (user_id)` replace). `verify` strips `.ics`, refuses tokens over 128 bytes, stamps `last_used_at` at most hourly (conditional on the hash). `Authenticator::calendar_feed` serves a valid token unconditionally; a bad one is `Ok(None)` and counts, and once the IP is over the limit misses are `RateLimited`.
- Password sign-in (`login`): `auth.local_enabled` read from the config per call (R6); both buckets reserved (counted) before bcrypt, IP first, so concurrent guesses cannot exceed the limit; lookup by username then email (exact); bcrypt in `spawn_blocking`, with `password::verify(_, None)` spending the dummy verification for unknown or password-less accounts. An account with TOTP or a passkey gets a 300 s `pending_totp` JWT (`issue_typed`) and no reset; as in Elixir it records nothing either, so this request's reservations are released (`RateLimiter::release`, a decrement, not a reset; resetting would let a known password buy unlimited code guesses) and the code step gets the full 10; otherwise both buckets reset, `record_login`, and a 30-day access token.
- Second factor (`complete_second_factor`): the pending token must verify and the account must still have a second factor (else `SignInExpired`). Both buckets are *reserved* (counted) before the code is checked, IP first, keyed on the account's username (Elixir `reserve_second_factor_attempt/2`: 50 per IP and 10 per user per 900 s). A normalized `Code::Totp` goes to `totp::check`, then `Accounts::advance_totp` writes the matched step with `UPDATE ... WHERE totp_last_used_at IS NULL OR < step`; a `Code::Recovery` goes to `redeem_recovery_code` (bcrypt over the unused codes in `spawn_blocking`, then `UPDATE ... WHERE used_at IS NULL`). Either conditional update makes concurrent reuse fail. A passkey-only account (no TOTP) is refused with `PasskeyUnavailable` unless it uses a recovery code (passkey sign-in is Phase 5).
- Limiter buckets: `login_ip:<ip>` (50/900 s), `login_username:<name>` (10/900 s; the name trimmed and lowercased, and replaced by `#<sha256 hex>` when over 64 characters so attacker-chosen keys stay small), `api_key_ip:<ip>` and `calendar_feed_ip:<ip>` (10/3600 s). The IP is the socket peer (`ConnectInfo`).

## HTTP (`src/api/`)

REST under `/api/v1/accounts` (all in the slice's `OpenApi` doc; regenerate `web/src/api/schema.d.ts` after changes). Sign-in errors use the kernel shape with codes `invalid_credentials` (401), `rate_limited` (429), `local_auth_disabled` (403), `sign_in_expired`, `invalid_code`, `passkey_unavailable` (401). `User` is `UserSummary` plus `preferences`.

- `GET /bootstrap` (public): `needs_setup`, `local_enabled`, `oidc_enabled: false`, `default_locale` (`ui.default_locale` through its registered def, else `DEFAULT_UI_LANGUAGE`, else `"en"`), `locales`.
- `POST /setup`: 409 once users exist, 403 when local sign-in is off; `password_mode: "random"` returns `generated_password` (24 url-safe characters) once; signs in.
- `POST /session`, `POST /session/totp`, `DELETE /session`; `GET|PATCH /me`, `POST /me/password`, `PATCH /me/preferences`; `GET|POST|DELETE /me/calendar-feed` (the URL is `{url_scheme}://{url_host}[:port]/calendar/feed/<token>.ics`, port omitted for `https` and for port 80).
- Cookies (`axum_extra` `CookieJar`): `mydia_session` (HttpOnly, `SameSite=Lax`, `Path=/`, `Max-Age=2592000`, `Secure` when `server.url_scheme` is `https`, read per request) and `mydia_pending_2fa` (same, `Max-Age=300`). Sign-out expires both.
- Browser routes: `POST /auth/local/login` (form `user[username]`, `user[password]`; 302 to `/`, `/auth/login/totp` or `/auth/login?error=<code>`; login-CSRF guard in place of Phoenix's `protect_from_forgery`: allowed when `Sec-Fetch-Site` is `same-origin` or `none`, or, without that header, when `Origin` (else `Referer`) is `http(s)://<Host>` or the configured public origin; otherwise 302 to `/auth/login?error=invalid_request`), `GET /auth/logout`, `GET /auth/auto-login?token=` (valid access token of an existing user becomes the cookie; else `/?error=invalid_token`; missing parameter 400), `GET /preferences` (302 to `/profile`, or `/auth/login` when not signed in).

## Credential primitives (`src/crypto/`)

Formats match Elixir so existing installs keep working (root global constraints, "Credentials match Elixir"):

- `password`: bcrypt `$2b$` cost 12 (`$2a$`/`$2y$` verify too). `verify(pw, None)` and `dummy_verify()` spend one bcrypt verify so unknown users cost the same time as wrong passwords.
- `jwt::Issuer`: Guardian HS512 tokens. `issue`/`verify` are the 30-day `"access"` wrappers around `issue_typed`/`verify_typed`. Time comes from the caller's `now` (not the system clock); `exp`/`nbf` get Guardian's 2 s drift. `aud` is written but not checked, as in Guardian.
- `api_key`: `mydia_ak_` + 32 alphanumerics, Argon2id m=65536 t=3 p=4, 32-byte hash. Verification reads parameters from the stored hash.
- `totp`: `decrypt_secret` opens `users.totp_secret` (Plug.Crypto `"XCP."` token, XChaCha20-Poly1305, AAD `"A128GCM"`, key PBKDF2-HMAC-SHA256(`secret_key_base`, `"user totp secret"`, 1000, 32)); `None` means undecryptable (e.g. rotated `secret_key_base`). `check` accepts the current and previous 30 s step (RFC 6238 SHA-1, 6 digits, constant-time compare), skips steps `<= last_used`, and returns the matched step time for `totp_last_used_at`. `normalize` strips whitespace and `-`, lowercases, and returns `Code::Totp`/`Recovery`/`Invalid`; recovery codes are checked with `password::verify` against unused `user_recovery_codes.code_hash`.
- `limiter::RateLimiter`: port of `ApiKeyRateLimiter` (fixed window from the first counted attempt, expired after more than `window` whole seconds). `spawn_sweeper` drops expired buckets every 10 min.
- The `fast-hash` feature (bcrypt cost 4, Argon2 m=256 t=1, Elixir's test values) is switched on by this crate's own dev-dependency on itself, so tests get it and normal builds do not. A build that selects this crate's test targets (`--all-targets`) unifies it into the library for that build, so never ship a binary built that way: `src/crypto/mod.rs` makes `fast-hash` without `debug_assertions` a `compile_error!`. The production constants (`PROD_COST`, `PROD_DUMMY_HASH`, `PROD_PARAMS`) are always compiled and unit-tested; `cfg!` only selects between them and the fast ones.

### Elixir fixtures and cross-check

`tests/fixtures/auth.json` is written by `scripts/gen-auth-fixtures.exs` from the Elixir checkout (commit 870a9ecb0) and committed once (hashes and tokens are random). The Elixir project needs its own toolchain (`../mydia/.devenv/profile/bin`, Elixir 1.20):

```
cd ../mydia && PATH=$PWD/.devenv/profile/bin:$PATH MIX_ENV=test \
  mix run --no-start <abs path>/scripts/gen-auth-fixtures.exs            # regenerate the fixture
cd ../mydia && PATH=$PWD/.devenv/profile/bin:$PATH MIX_ENV=test \
  mix run --no-start <abs path>/scripts/gen-auth-fixtures.exs <token>    # Guardian decode_and_verify
```

To check a Rust-issued token, issue one with `Issuer::new(b"test-secret-key-for-jwt-signing")` and `Utc::now()` (Guardian checks against its own clock) and pass it as `<token>`; Elixir must print `decode_and_verify: {:ok, %{...}}`.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.
- String-array columns (`TextArray`) in `api_keys`, `user_access_restrictions` are re-encoded for the backend in `before_save`: write them only through `ActiveModel` `insert`/`update`/`save`, and do not filter on them (see `mydia_db::types`).

## Tests and ledger

- `tests/crypto.rs`: credential primitives against the Elixir fixtures, plus the rate limiter on a `FixedClock`.
- `tests/users.rs`: the `Accounts` service on SQLite and Postgres (validation messages, setup and demotion races, preferences, restrictions and events, admin restore).
- `tests/session.rs`: the real router (REST and browser routes) built from `AccountsFeature` (`provide`, `start`) on both backends with a `FixedClock` and the Elixir fixtures: setup, login, limits, TOTP and recovery codes, API keys, the Elixir-issued JWT, cookies and the calendar feed.
- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-accounts`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

# accounts

Feature slice `accounts` (package `mydia-accounts`), mounted at `/api/v1/accounts`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `accounts`, `auth`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `api_keys`, `calendar_feed_tokens`, `custom_themes`, `user_access_restrictions`, `user_passkeys`, `user_preferences`, `user_recovery_codes`, `users`.

## Public API

`AccountsFeature` implements `mydia_http::Feature`: no routes yet; `settings()` returns the `auth.*` definitions (`src/settings.rs`); `start` spawns `Accounts::restore_admin`. `entities` and `crypto` are public for this crate's integration tests; other slices must not use them (spec §3.2 rule 2). `AccountsError` (implements `Classify`) is the slice error type: `Invalid { field, message }` (Elixir changeset or flash text), `Conflict`, `NotFound`, `Forbidden`, `Db`, `Settings`, `Hash`.

`Accounts::new(db, clock, events)` is the service (cheap to clone). Handlers call it and hold no logic.

- Users (`src/users.rs`, ports `Accounts`, `User`, `AdminGuard`): `user_count`, `get_user`, `create_user(NewUser)` (Elixir `User.changeset/2` validations and messages; uniqueness is case-sensitive), `create_first_admin` (role forced to admin, non-blank password, `Conflict("setup already completed")` once users exist), `set_role(actor, id, role)` and `delete_user(actor, id)` (admin actor; last-admin guard; self-delete refused; a `RESTRICT` foreign key gives `Conflict("Failed to delete user")`), `set_password`, `change_own_password(id, current, new, confirm)`, `update_profile(id, ProfileUpdate)` (`None` leaves a field, blank clears it), `reset_second_factors`, `list_users(q, role) -> Vec<UserSummary>`, `record_login`, `restore_admin`. `User`/`UserSummary` never carry credentials. bcrypt runs in `spawn_blocking`.
- Concurrency: the last-admin check reads the admin rows inside `write_txn` with `lock_exclusive()` (`FOR UPDATE` on Postgres, not rendered on SQLite, where `BEGIN IMMEDIATE` serializes writers). `create_first_admin` takes `mydia_db::dialect::lock_table_for_insert(txn, "users")` (Postgres `LOCK TABLE ... IN SHARE ROW EXCLUSIVE MODE`) before counting. `tests/users.rs` races both 12 rounds per backend on a multi-thread runtime; without the locks they fail on Postgres.
- Preferences (`src/prefs.rs`, ports `UserPreference`): `preferences(user_id)` creates the row (`ON CONFLICT (user_id) DO NOTHING`, then re-read) and returns the stored map over `default_preferences()` (`@defaults`). `update_preferences(user_id, delta)` merges under a row lock and validates per `RULES` (Elixir order and `"invalid value for <key>: <value>"`; enums and booleans over the merged map, `radius`/`interface_language`/`time_zone` only when changed); `add_movie_library_path_id`/`add_series_library_path_id` in the delta must exist (`mydia_settings::library_path_exists`; Elixir's `"unknown <key>: <id>"`). Unknown keys are stored untouched. `LOCALES` is `en es pt_BR sr cnr` (Elixir `priv/gettext`). Not yet validated: theme slots, Discover country/services, home widgets, poster fields, library listing, `add_quality_profile_id`, and the library path's type.
- Restrictions (`src/restrictions.rs`, ports `AccessRestriction`): `restrictions`, `set_restrictions(user_id, categories, age)` (`CONTENT_AGES`, `CATEGORIES`; admins refused), `clear_restrictions`. Each change publishes `RestrictionsChanged { user_id }` (topic `accounts.restrictions_changed`, audience `UserOrMinRole(user_id, Admin)`). Elixir's token-cache, HLS-session and shelf side effects belong to later phases.
- Settings (`src/settings.rs`): `auth.local_enabled` (default true), `auth.oidc_enabled` (false), `auth.oidc_link_by_email` (false), `auth.oidc_default_role` (`"guest"`, one of `guest readonly user`). `SettingDef` has no default field, so readers fall back to the `DEFAULT_*` constants. Read them per request (ruling R6).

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
- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-accounts`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

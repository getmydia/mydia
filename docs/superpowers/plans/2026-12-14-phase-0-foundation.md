# Phase 0: Foundation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A `mydia` binary that starts against an existing Elixir mydia database on SQLite or Postgres, serves an embedded React SPA and a health endpoint, with a parity ledger listing every Elixir surface as `todo`.

**Architecture:** Cargo workspace of kernel crates (core, db, events, config, http), one skeleton crate per feature slice holding its generated SeaORM entities and `PARITY.toml`, shared crates copied from `mydia/native`, a `parity` CLI that inventories `../mydia`, and a React SPA in `web/` embedded into the server binary.

**Tech Stack:** Rust 1.97.0, tokio, axum 0.8, SeaORM 2.x (sqlx SQLite + Postgres), utoipa, figment, serde, thiserror, tracing, rust-embed, cargo-nextest; React 19, TypeScript, Vite, TanStack Router + Query, openapi-typescript + openapi-fetch, Tailwind 4, daisyUI 5, Vitest, Playwright, pnpm.

**Spec:** `docs/superpowers/specs/2026-12-14-mydia-rs-port-design.md`

## Global Constraints

- Rust toolchain pinned to `1.97.0` in `rust-toolchain.toml` (same as mydia).
- Workspace lints copied verbatim from `../mydia/server/Cargo.toml` `[workspace.lints.*]`; `unsafe_code = "deny"` except in copied shared crates that already allow it.
- Tracked mydia commit: `870a9ecb0`. Baseline Elixir migration version: `20261213123300` (latest file in `priv/repo/migrations` at that commit; verify in Task 3).
- One binary, named `mydia`, default port `4000`, default host `0.0.0.0` (Elixir defaults).
- Backend chosen at runtime. SQLite pragmas pinned, not configurable: `journal_mode=WAL`, `synchronous=NORMAL`, `cache_size=-64000`, `temp_store=MEMORY`, `foreign_keys=ON`, `busy_timeout=30000`, and every write transaction begins with `BEGIN IMMEDIATE`.
- Elixir's on-disk encodings are the contract (observed in a real mydia SQLite DB): UUIDs as hyphenated lowercase TEXT, `utc_datetime` as `YYYY-MM-DDTHH:MM:SSZ`, `utc_datetime_usec` as `YYYY-MM-DDTHH:MM:SS.ffffffZ`, maps as JSON TEXT, booleans as INTEGER 0/1. On Postgres: `uuid`, `timestamp(0)`/`timestamp` without time zone holding UTC, `jsonb`, `boolean`.
- Slices never write backend-specific SQL; only `mydia-db`'s `dialect` module does.
- All tests that touch a database run on SQLite always, and on Postgres when `MYDIA_TEST_POSTGRES_URL` is set. CI sets it and sets `MYDIA_REQUIRE_POSTGRES=1`, which turns a missing URL into a test failure.
- Config precedence: defaults < YAML file < database overlay (`config_settings` table, dotted keys such as `media.default_quality_profile_id`) < environment. The `database` section never reads the database overlay.
- Slice list (18): `accounts settings library system streaming subtitles remote_access library_api metadata collections quality indexers downloads import_lists requests vpn plugins media_servers`. Kernel-owned surfaces go to the pseudo-slice `kernel`.
- No GraphQL, auth, SSE or jobs runtime in this phase. GraphQL starts with the first slice that serves the player; SSE and auth in Phase 1; jobs per the decision in Task 15.

## Review Focus

1. **A row Elixir wrote is read correctly, and a row mydia-rs writes is readable by Elixir**: UUID TEXT, `...Z` timestamps, JSON TEXT on SQLite; native types on Postgres. Pinned in Task 5.
2. **Pointing mydia-rs at an Elixir DB one migration behind or ahead** must refuse to start with a message naming the versions, never migrate or corrupt it. Pinned in Task 6.
3. **Existing Postgres deployments configured only through `DATABASE_TYPE=postgres` + `DATABASE_HOST/PORT/NAME/USER/PASSWORD/SSL_MODE`** must connect with no new variables. Pinned in Task 8.
4. **Refreshing the browser on a client-side SPA route** (`/admin/indexers`) must return `index.html`, while an unknown `/api/...` path must return a JSON 404, not the SPA. Pinned in Task 13.
5. **A parity entry marked `verified` whose evidence test was skipped or ignored** must fail the check. Pinned in Task 11.
6. **Two concurrent SQLite write transactions** must serialize instead of failing with `SQLITE_BUSY` on lock upgrade (mydia issue #283). Pinned in Task 4.

---

## File Structure

```
Cargo.toml                         workspace members, [workspace.dependencies], lints
rust-toolchain.toml
.config/nextest.toml               ci profile with JUnit output
.github/workflows/ci.yml
AGENTS.md                          repo map, conventions, how to run tests
crates/kernel/core/                mydia-core: Clock, ErrorKind
crates/kernel/db/                  mydia-db: connect, txn, codecs, dialect, migrate, harness
  baseline/{sqlite.sql,postgres.sql,BASELINE.toml}
crates/kernel/events/              mydia-events
crates/kernel/config/              mydia-config
crates/kernel/http/                mydia-http: Feature, AppState, router, ApiError, OpenAPI
crates/kernel/PARITY.toml          ledger for kernel-owned surfaces
crates/features/<slice>/           mydia-<slice> ×18: lib.rs (Feature impl), entities/, PARITY.toml, AGENTS.md
crates/shared/                     copied from ../mydia/native
crates/server/                     mydia-server, bin `mydia`
parity/                            mydia-parity, bin `parity`; slices.toml; inventory.json
scripts/capture-baseline.sh
web/                               React SPA
docs/plan/{roadmap.md,parity.md}
docs/decisions/0001-jobs.md
```

---

### Task 1: Workspace, `mydia-core`, CI skeleton

**Files:**
- Create: `Cargo.toml`, `rust-toolchain.toml`, `.config/nextest.toml`, `.github/workflows/ci.yml`, `AGENTS.md`, `.gitignore`
- Create: `crates/kernel/core/{Cargo.toml,src/lib.rs,src/clock.rs,src/error.rs}`

**Interfaces:**
- Produces:
  - `mydia_core::clock::{Clock (trait: fn now(&self) -> DateTime<Utc>), SystemClock, FixedClock::new(DateTime<Utc>)}`; `Clock: Send + Sync`.
  - `mydia_core::error::{ErrorKind { NotFound, Invalid, Unauthorized, Forbidden, Conflict, Unavailable, Internal }, Classify (trait: fn kind(&self) -> ErrorKind)}`. Every slice error enum implements `Classify`.

- [ ] **Step 1:** Write `Cargo.toml`: `[workspace] resolver = "3"`, `members = ["crates/kernel/*", "crates/features/*", "crates/shared/*", "crates/server", "parity"]`, `[workspace.package] edition = "2024", license = "AGPL-3.0-or-later"`, `[workspace.lints]` copied verbatim from `../mydia/server/Cargo.toml`, `[profile.release]` copied from the same file. Put every shared dependency version in `[workspace.dependencies]` as it is introduced by later tasks.
- [ ] **Step 2:** Write the failing tests in `crates/kernel/core/src/clock.rs`: `fixed_clock_returns_its_instant` (`FixedClock::new(t).now() == t`) and `system_clock_is_monotonic_enough` (two calls, second `>=` first).
- [ ] **Step 3:** Run `cargo nextest run -p mydia-core`. Expected: FAIL (types missing).
- [ ] **Step 4:** Implement `Clock`, `SystemClock`, `FixedClock`, `ErrorKind`, `Classify`.
- [ ] **Step 5:** Run `cargo nextest run -p mydia-core && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --check`. Expected: PASS.
- [ ] **Step 6:** Write `.config/nextest.toml` with a `ci` profile: `junit.path = "junit.xml"`, `fail-fast = false`.
- [ ] **Step 7:** Write `.github/workflows/ci.yml` with jobs `rust` (fmt, clippy `-D warnings`, `cargo nextest run --workspace --profile ci` with a `postgres:17` service, env `MYDIA_TEST_POSTGRES_URL=postgres://postgres:postgres@localhost:5432/postgres` and `MYDIA_REQUIRE_POSTGRES=1`, upload `target/nextest/ci/junit.xml` as artifact `junit`). Later tasks add jobs to this file.
- [ ] **Step 8:** Write `AGENTS.md`: one paragraph on what mydia-rs is (link the spec), the directory map above, the slice rules from spec §3.2, and the test commands.
- [ ] **Step 9:** Commit: `git add -A && git commit -m "chore: workspace skeleton, mydia-core, CI"`.

### Task 2: Copy shared crates

**Files:**
- Create: `crates/shared/{mydia_p2p_core,mydia_media_names,mydia_subsync,mydia_plugin_sdk,mydia_plugin_macros,cardigann_guest}/` (copied)
- Modify: `Cargo.toml` (members/exclude)

**Interfaces:**
- Produces: crates `mydia_p2p_core`, `mydia-media-names`, `mydia_subsync`, `mydia-plugin-sdk`, `mydia-plugin-macros` building in this workspace. `cardigann_guest` is copied but listed in `[workspace] exclude` because it builds for `wasm32-wasip2`.

- [ ] **Step 1:** Copy each directory from `../mydia/native` at commit `870a9ecb0` with `git -C ../mydia archive 870a9ecb0 native/<name> | tar -x --strip-components=1 -C crates/shared`. Do not copy `mydia_p2p` (the NIF wrapper).
- [ ] **Step 2:** In `mydia_subsync/Cargo.toml` change `crate-type = ["cdylib"]` to `["rlib"]` and remove any Rustler dependency or `rustler::init!` (it was a NIF entry point; keep the library functions). Fix relative `path =` dependencies to the new layout. Keep each crate's own `[lints]` sections unchanged.
- [ ] **Step 3:** Run `cargo nextest run -p mydia_p2p_core -p mydia-media-names -p mydia_subsync -p mydia-plugin-sdk -p mydia-plugin-macros`. Expected: PASS, with the same test count as in `../mydia/native` (run `cargo nextest list` in both to compare).
- [ ] **Step 4:** Add `crates/shared/README.md`: copied from mydia at `870a9ecb0`; drift is reconciled when the repositories merge; `p2p_core` must stay protocol-identical to the player's copy.
- [ ] **Step 5:** Commit: `git commit -m "chore: copy shared crates from mydia/native@870a9ecb0"`.

### Task 3: Capture the Elixir baseline schema

**Files:**
- Create: `scripts/capture-baseline.sh`
- Create: `crates/kernel/db/baseline/sqlite.sql`, `crates/kernel/db/baseline/postgres.sql`, `crates/kernel/db/baseline/BASELINE.toml`

**Interfaces:**
- Produces: `BASELINE.toml` with `mydia_commit = "870a9ecb0"`, `elixir_version = <i64>`, `migration_count = <usize>`. Each `.sql` file contains the complete schema (tables, indexes, triggers, views) in dependency order, followed by `INSERT`s of every `schema_migrations` row Elixir has at that commit, so a database built from it is also one Elixir accepts as current.

- [ ] **Step 1:** Write `scripts/capture-baseline.sh <mydia-repo> <commit>`:
  - `git -C <mydia-repo> worktree add --detach "$tmp/src" <commit>`; copy `<mydia-repo>/deps` into it (avoids a network fetch; mix.lock pins versions).
  - SQLite: in `$tmp/src`, `MIX_ENV=test MIX_TEST_PARTITION=_baseline MIX_BUILD_PATH=$tmp/_build_sqlite mix do ecto.create, ecto.migrate`. Dump with `python3 -I` + `sqlite3`: every non-null `sql` from `sqlite_master` excluding `sqlite_%` names, ordered by `rowid`, each terminated by `;`, then `INSERT INTO schema_migrations ...` rows ordered by version.
  - Postgres: `docker run -d --rm -p 5433:5432 -e POSTGRES_PASSWORD=postgres postgres:17`; `DATABASE_TYPE=postgres MIX_ENV=test MIX_BUILD_PATH=$tmp/_build_pg DATABASE_NAME=mydia_baseline mix do ecto.create, ecto.migrate`; `pg_dump --schema-only --no-owner --no-privileges --no-comments` plus `pg_dump --data-only --inserts -t schema_migrations`, via `docker exec`. Strip `SET`/`SELECT pg_catalog.set_config` preamble lines.
  - Write `BASELINE.toml` (commit, max version, row count). Remove the worktree and container on exit (`trap`).
- [ ] **Step 2:** Run `scripts/capture-baseline.sh ../mydia 870a9ecb0`. Expected: both `.sql` files written; `BASELINE.toml` `elixir_version` equals the newest filename prefix in `git -C ../mydia ls-tree --name-only 870a9ecb0 priv/repo/migrations/`, and `migration_count` equals that directory's file count. If they differ, stop and investigate before continuing; update Global Constraints if the version is not `20261213123300`.
- [ ] **Step 3:** Commit the script and the three baseline files: `git commit -m "feat(db): capture Elixir baseline schema at 870a9ecb0"`.

### Task 4: `mydia-db` connection, pinned SQLite settings, write transactions, test harness

**Files:**
- Create: `crates/kernel/db/{Cargo.toml,src/lib.rs,src/connect.rs,src/txn.rs,src/harness.rs,src/error.rs}`
- Test: `crates/kernel/db/tests/connect.rs`

**Interfaces:**
- Consumes: `mydia_core::error::{ErrorKind, Classify}`.
- Produces:
  - `enum Backend { Sqlite, Postgres }`
  - `struct DbConfig { url: String, pool_size: u32 }`
  - `async fn connect(cfg: &DbConfig) -> Result<Db, DbError>`; `Db: Clone`, `Db::conn(&self) -> &sea_orm::DatabaseConnection`, `Db::backend(&self) -> Backend`
  - `async fn Db::write_txn<T, F>(&self, f: F) -> Result<T, DbError>` where `F: for<'c> FnOnce(&'c DatabaseTransaction) -> BoxFuture<'c, Result<T, DbError>> + Send`. On SQLite the transaction must begin with `BEGIN IMMEDIATE`; on Postgres a normal `BEGIN`.
  - `DbError` (thiserror) implementing `Classify`; variants include `Connect`, `Query(sea_orm::DbErr)`, plus those added in Task 6.
  - Feature `harness` (enabled by dev-dependents): `fn backends() -> Vec<Backend>` (Postgres included when `MYDIA_TEST_POSTGRES_URL` is set; panics when it is unset and `MYDIA_REQUIRE_POSTGRES=1`); `async fn TestDb::empty(backend) -> TestDb` (SQLite: temp file; Postgres: creates database `mydia_test_<uuid simple>` via the admin URL, dropped on `Drop` best-effort); `TestDb::db(&self) -> &Db`; `TestDb::url(&self) -> &str`.

- [ ] **Step 1:** Write failing tests in `tests/connect.rs`:
  - `sqlite_pragmas_are_pinned`: on a `TestDb::empty(Sqlite)`, `PRAGMA journal_mode` = `wal`, `synchronous` = `1`, `foreign_keys` = `1`, `busy_timeout` = `30000`, `cache_size` = `-64000`, `temp_store` = `2`.
  - `write_txn_takes_the_write_lock_at_begin_on_sqlite`: open a `write_txn` whose closure performs only a `SELECT 1` and then signals and waits on a `tokio::sync::Notify`; while it waits, a second raw sqlx connection to the same file with `busy_timeout=0` runs `BEGIN IMMEDIATE` and must fail with `database is locked`.
  - `concurrent_write_txns_serialize_on_sqlite`: 8 tasks each `write_txn` read-then-increment a counter row; final value is 8 and no task errors.
  - `connects_to_each_backend`: for each `backends()`, `SELECT 1` succeeds.
- [ ] **Step 2:** Run `cargo nextest run -p mydia-db`. Expected: FAIL (crate empty).
- [ ] **Step 3:** Implement `connect` building SeaORM `ConnectOptions` from the URL; for SQLite apply the pinned pragmas through the underlying `SqliteConnectOptions` (`create_if_missing(true)`). Implement `write_txn`; the mechanism for `BEGIN IMMEDIATE` is the implementer's choice (e.g. SeaORM's transaction config if it exposes the SQLite begin mode, otherwise executing `BEGIN IMMEDIATE` on a pinned connection and wrapping it), as long as the tests above hold. Implement the harness.
- [ ] **Step 4:** Run `cargo nextest run -p mydia-db`, then again with `MYDIA_TEST_POSTGRES_URL` pointing at a local `docker run -p 5432:5432 -e POSTGRES_PASSWORD=postgres postgres:17`. Expected: PASS both times.
- [ ] **Step 5:** Commit: `git commit -m "feat(db): connection, pinned SQLite settings, immediate write txns, test harness"`.

### Task 5: Column codecs compatible with Elixir's encodings

**Files:**
- Create: `crates/kernel/db/src/types.rs`
- Test: `crates/kernel/db/tests/types.rs`

**Interfaces:**
- Consumes: `Db`, `Backend`, harness from Task 4.
- Produces (all usable as SeaORM entity field types, `Option<_>` included):
  - `DbUuid(uuid::Uuid)` — SQLite: hyphenated lowercase TEXT; Postgres: `uuid`.
  - `UtcSeconds(DateTime<Utc>)` — Ecto `utc_datetime`; SQLite TEXT `%Y-%m-%dT%H:%M:%SZ`; Postgres `timestamp(0)` without time zone; sub-second input is truncated on write.
  - `UtcMicros(DateTime<Utc>)` — Ecto `utc_datetime_usec`; SQLite TEXT `%Y-%m-%dT%H:%M:%S%.6fZ`; Postgres `timestamp` without time zone.
  - `NaiveSeconds(NaiveDateTime)` — Ecto `naive_datetime`; SQLite TEXT `%Y-%m-%dT%H:%M:%S`; Postgres `timestamp(0)`.
  - `JsonMap(serde_json::Value)` — SQLite TEXT (compact JSON); Postgres `jsonb`.
  - `bool` fields use SeaORM's own `bool` (INTEGER 0/1 on SQLite already matches).

- [ ] **Step 1:** Write failing tests in `tests/types.rs`. For each backend, create a scratch table with one column of each Elixir column type as the baseline uses them (on Postgres: `uuid`, `timestamp(0)`, `timestamp`, `jsonb`, `boolean`; on SQLite: `TEXT`, `TEXT`, `TEXT`, `TEXT`, `INTEGER`):
  - `reads_values_written_in_elixir_format`: insert with raw SQL literals exactly as Elixir writes them (`'b0f2d6e3-12c0-43cf-a867-e0d89dee7e43'`, `'2026-08-18T21:01:36Z'`, `'2026-08-18T21:01:36.123456Z'`, `'2026-08-18T21:01:36'`, `'{"a":1}'`, `1`), then read through a SeaORM entity; values equal the expected Rust values.
  - `writes_values_in_elixir_format`: insert through the entity; read back with raw SQL as text (`CAST(col AS TEXT)` on SQLite, `col::text` on Postgres); SQLite strings equal the literals above byte-for-byte; Postgres values equal `b0f2d6e3-...`, `2026-08-18 21:01:36`, `2026-08-18 21:01:36.123456`, `{"a": 1}`.
  - `filters_by_uuid_and_time`: `Entity::find().filter(Column::Id.eq(DbUuid(..)))` and `.filter(Column::At.gt(UtcSeconds(..)))` return the expected row on both backends (this is the case where a TEXT-vs-uuid binding mismatch shows up).
  - `utc_seconds_truncates_subseconds`: writing `21:01:36.999` stores `...36Z`.
- [ ] **Step 2:** Run `cargo nextest run -p mydia-db --test types`. Expected: FAIL.
- [ ] **Step 3:** Implement the codecs. Note that SeaORM/sqlx bind `uuid::Uuid` as a BLOB on SQLite and chrono types in a different text format, so the default types cannot be used. The value must be bound per backend (TEXT on SQLite, native on Postgres). Choosing the mechanism is part of this task (custom `ValueType` + `TryGetable`, `select_as`/`save_as` casts on Postgres only, or a backend-aware wrapper). Record the choice and why in a doc comment at the top of `types.rs`. Do not use SQL `CAST(... AS uuid)` on SQLite: SQLite treats an unknown type name as NUMERIC affinity, which can mangle UUIDs whose prefix parses as a number.
- [ ] **Step 4:** Run the tests on both backends. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(db): column codecs matching Elixir encodings on both backends"`.

### Task 6: Migration runner, baseline install and adoption, dialect helper

**Files:**
- Create: `crates/kernel/db/src/migrate.rs`, `crates/kernel/db/src/dialect.rs`
- Modify: `crates/kernel/db/src/error.rs`, `crates/kernel/db/src/harness.rs`
- Test: `crates/kernel/db/tests/migrate.rs`, `crates/kernel/db/tests/dialect.rs`

**Interfaces:**
- Consumes: Task 3 baseline files (embedded with `include_str!`), Task 4 `Db`.
- Produces:
  - `const BASELINE_ELIXIR_VERSION: i64` (parsed from `BASELINE.toml` at build time or duplicated with a test asserting they match).
  - `struct Migration { name: String /* UTC timestamp prefix, e.g. "20270105120000_add_x" */, migration: Box<dyn sea_orm_migration::MigrationTrait> }`
  - `async fn migrate(db: &Db, feature_migrations: Vec<Migration>) -> Result<MigrateOutcome, DbError>`; `enum MigrateOutcome { Installed, Adopted { elixir_version: i64 }, AlreadyCurrent }` plus `applied: Vec<String>` (return `(MigrateOutcome, Vec<String>)`).
  - New `DbError` variants: `ElixirSchemaTooOld { found: i64, required: i64 }` (message: "This database was last migrated by mydia at version {found}. Upgrade mydia (Elixir) to the version that includes migration {required}, start it once, then start mydia-rs."), `ElixirSchemaTooNew { unknown: Vec<i64> }` (message names the versions), `UnknownState(String)` (non-empty DB with neither `schema_migrations` nor `mydia_migrations`).
  - mydia-rs's own ledger table: `mydia_migrations(name TEXT PRIMARY KEY, applied_at TEXT/timestamp NOT NULL)`; the baseline is recorded as name `00000000000000_baseline`.
  - Harness: `async fn TestDb::migrated(backend) -> TestDb` (empty + `migrate(db, vec![])`).
  - `dialect::json_text(backend: Backend, column: impl Into<SimpleExpr>, path: &[&str]) -> SimpleExpr` — SQLite `json_extract(col, '$.a.b')`, Postgres `col #>> '{a,b}'`.
- Algorithm for `migrate` (in order, inside `write_txn` where the backend allows DDL in a transaction):
  1. `mydia_migrations` exists → skip to step 4.
  2. `schema_migrations` exists: `max(version)` == baseline → record baseline as applied (`Adopted`); `< baseline` → `ElixirSchemaTooOld`; any version `> baseline` → `ElixirSchemaTooNew` listing them. Never alter the DB on an error path.
  3. No user tables at all → execute the baseline SQL for the backend, record baseline (`Installed`). Any other state → `UnknownState`.
  4. Apply feature migrations whose names are not in `mydia_migrations`, sorted by name; reject duplicate names; record each.

- [ ] **Step 1:** Write failing tests in `tests/migrate.rs`, each looping over `backends()`:
  - `installs_baseline_on_empty_database`: outcome `Installed`; table count equals the count of `CREATE TABLE` statements in the baseline SQL; `max(version)` in `schema_migrations` equals `BASELINE_ELIXIR_VERSION`.
  - `adopts_current_elixir_database`: execute the baseline SQL directly (this is what an Elixir-migrated DB looks like), then `migrate` → `Adopted { elixir_version: BASELINE_ELIXIR_VERSION }`; no table was created or altered (compare schema dump before/after, excluding `mydia_migrations`).
  - `refuses_older_elixir_database`: baseline SQL, then `DELETE FROM schema_migrations WHERE version = <max>` → `ElixirSchemaTooOld { found: <second highest>, required: BASELINE }`; `mydia_migrations` does not exist afterwards.
  - `refuses_newer_elixir_database`: baseline SQL plus `INSERT INTO schema_migrations VALUES (29991231000000, ...)` → `ElixirSchemaTooNew { unknown: vec![29991231000000] }`.
  - `refuses_unknown_database`: a DB with only `CREATE TABLE foo(x)` → `UnknownState`.
  - `applies_feature_migrations_in_name_order_once`: two test migrations given out of order create tables `a` then `b` (b's migration fails if `a` is missing); second `migrate` call applies nothing.
  - `rejects_duplicate_migration_names`.
- [ ] **Step 2:** Write failing test `tests/dialect.rs::json_text_extracts_nested_text` on both backends against a scratch table holding `{"a":{"b":"x"}}`.
- [ ] **Step 3:** Run `cargo nextest run -p mydia-db`. Expected: FAIL.
- [ ] **Step 4:** Implement `migrate`, the new errors, `TestDb::migrated`, and `dialect::json_text`.
- [ ] **Step 5:** Run on both backends. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(db): baseline install, Elixir adoption, feature migrations, json dialect helper"`.

### Task 7: `mydia-events`

**Files:**
- Create: `crates/kernel/events/{Cargo.toml,src/lib.rs}`

**Interfaces:**
- Produces:
  - `trait Event: Clone + Serialize + Send + Sync + 'static { const TOPIC: &'static str; }`
  - `struct EventBus` (`Clone`), `EventBus::new(capacity: usize)`, `fn publish<E: Event>(&self, event: E)` (never blocks, never errors when there are no subscribers), `fn subscribe<E: Event>(&self) -> tokio::sync::broadcast::Receiver<E>`, `fn subscribe_all(&self) -> broadcast::Receiver<Envelope>`
  - `struct Envelope { topic: &'static str, at: DateTime<Utc>, payload: serde_json::Value }` (`Clone`, `Serialize`)
  - `EventBus::with_clock(capacity, Arc<dyn Clock>)` for deterministic `at` in tests.

- [ ] **Step 1:** Write failing tests in `src/lib.rs`: `typed_subscriber_receives_only_its_topic` (two event types; a subscriber of A never sees B), `subscribe_all_receives_envelopes_with_topic_and_payload`, `publish_without_subscribers_is_ok`, `lagging_subscriber_gets_lagged_error_not_a_panic` (capacity 2, publish 5, first `recv` is `Err(Lagged(_))`).
- [ ] **Step 2:** Run `cargo nextest run -p mydia-events`. Expected: FAIL.
- [ ] **Step 3:** Implement with one `broadcast::Sender<Envelope>` plus a type-keyed map (`TypeId` → `Box<dyn Any>` holding `broadcast::Sender<E>`) behind a `RwLock`.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(events): typed in-process event bus"`.

### Task 8: `mydia-config`

**Files:**
- Create: `crates/kernel/config/{Cargo.toml,src/lib.rs,src/sections.rs,src/database.rs,src/overlay.rs}`
- Test: `crates/kernel/config/tests/{bootstrap.rs,overlay.rs}`

**Interfaces:**
- Consumes: `mydia_db::{Db, DbConfig}` (overlay read only).
- Produces:
  - `struct LoadOptions { config_file: PathBuf /* default "config/config.yml" */, env: HashMap<String, String> /* default std::env::vars() */ }`
  - `trait Section: DeserializeOwned + Serialize + Default { const KEY: &'static str; const ENV: &'static [(&'static str, &'static str)] /* (VAR, "dotted.key") */; }`
  - `struct ServerConfig { port: u16 = 4000, host: String = "0.0.0.0", url_scheme: String = "http", url_host: String = "localhost", secret_key_base: Option<String>, guardian_secret_key: Option<String> }`, `KEY = "server"`, `ENV = [("PORT","server.port"), ("HOST","server.host"), ("URL_SCHEME","server.url_scheme"), ("URL_HOST","server.url_host"), ("PHX_HOST","server.url_host"), ("SECRET_KEY_BASE","server.secret_key_base"), ("GUARDIAN_SECRET_KEY","server.guardian_secret_key")]`. Check `../mydia/lib/mydia/config/loader.ex` for how `PHX_HOST` and `URL_HOST` interact and match it; the test pins whichever precedence Elixir uses.
  - `struct DatabaseConfig { path: PathBuf = "mydia_dev.db", pool_size: u32 = 5 }` (Elixir's keys and defaults) and `fn DatabaseConfig::resolve(&self, env: &HashMap<String,String>) -> DbConfig`: `DATABASE_URL` wins if set; else if `DATABASE_TYPE` is `postgres`/`postgresql`, build `postgres://{DATABASE_USER|postgres}:{DATABASE_PASSWORD}@{DATABASE_HOST|localhost}:{DATABASE_PORT|5432}/{DATABASE_NAME|mydia}` with `sslmode=disable` when `DATABASE_SSL_MODE=disable`, else `sslmode=prefer`; else `sqlite://{DATABASE_PATH|path}`. `POOL_SIZE` maps to `database.pool_size`.
  - `fn load_bootstrap(opts: &LoadOptions) -> Result<Bootstrap, ConfigError>`; `Bootstrap { server: ServerConfig, database: DatabaseConfig, db: DbConfig }` (defaults < YAML < env; no overlay).
  - `async fn load(opts: &LoadOptions, db: &Db) -> Result<Config, ConfigError>`; `Config::section<S: Section>(&self) -> Result<S, ConfigError>` (defaults < YAML < `config_settings` overlay < env). The overlay reads `key`/`value` rows; `value` is parsed as YAML scalar so `"5"` becomes a number when the target field is numeric.
  - `ConfigError` names the offending key and source in its message.

- [ ] **Step 1:** Write failing tests in `tests/bootstrap.rs`: `defaults_match_elixir` (port 4000, host `0.0.0.0`, path `mydia_dev.db`, pool 5); `yaml_overrides_defaults` (temp file `server: {port: 4100}`); `env_overrides_yaml` (`PORT=4200` wins over YAML 4100); `postgres_from_elixir_env_vars` (`DATABASE_TYPE=postgres`, `DATABASE_HOST=db`, `DATABASE_PASSWORD=pw` → `postgres://postgres:pw@db:5432/mydia?sslmode=prefer`); `database_url_wins`; `sqlite_path_from_env` (`DATABASE_PATH=/config/mydia.db` → `sqlite:///config/mydia.db`); `invalid_port_names_key_and_source` (`PORT=abc` error mentions `PORT`).
- [ ] **Step 2:** Write failing tests in `tests/overlay.rs` on both backends using `TestDb::migrated`: `overlay_overrides_yaml_but_not_env` (row `server.url_host=overlay.example`; YAML sets another; env unset → overlay value; with `URL_HOST` set → env value); `overlay_never_applies_to_database_section` (row `database.pool_size=99` is ignored by `load_bootstrap` and by `Config::section::<DatabaseConfig>()`).
- [ ] **Step 3:** Run `cargo nextest run -p mydia-config`. Expected: FAIL.
- [ ] **Step 4:** Implement with figment (`Serialized::defaults`, `Yaml::file`, a custom `Provider` for the overlay, a custom `Provider` that maps `ENV` tables to dotted keys). Collect `ENV` tables from all sections passed to the loader; slices add sections later.
- [ ] **Step 5:** Run on both backends. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(config): layered config with Elixir keys, env vars and DB overlay"`.

### Task 9: `mydia-http`: Feature trait, router, health, OpenAPI, errors

**Files:**
- Create: `crates/kernel/http/{Cargo.toml,src/lib.rs,src/feature.rs,src/state.rs,src/error.rs,src/router.rs,src/openapi.rs}`
- Test: `crates/kernel/http/tests/router.rs`

**Interfaces:**
- Consumes: `Db`, `Migration` (Task 6), `EventBus` (Task 7), `Config` (Task 8), `ErrorKind`/`Classify` (Task 1).
- Produces:
  - `#[derive(Clone)] struct AppState { db: Db, events: EventBus, config: Arc<Config>, clock: Arc<dyn Clock> }`
  - `trait Feature: Send + Sync { fn name(&self) -> &'static str; fn routes(&self) -> axum::Router<AppState> { Router::new() } fn openapi(&self) -> utoipa::openapi::OpenApi { OpenApi::default() } fn migrations(&self) -> Vec<Migration> { vec![] } }` — routes are nested by the kernel under `/api/v1/{name}`.
  - `struct ApiError { kind: ErrorKind, code: &'static str, message: String }`, `impl<E: Classify + Display> From<E> for ApiError`, `IntoResponse` → status from kind (`NotFound` 404, `Invalid` 422, `Unauthorized` 401, `Forbidden` 403, `Conflict` 409, `Unavailable` 503, `Internal` 500) and body `{"error":{"code":..., "message":...}}`; `Internal` hides the message (`"internal error"`) and logs it.
  - `fn api_router(state: AppState, features: &[Arc<dyn Feature>]) -> axum::Router` — mounts `GET /api/v1/health` → `200 {"status":"ok","version":env!("CARGO_PKG_VERSION")}`, `GET /api/v1/openapi.json` (kernel paths merged with every feature's `openapi()`, info title `mydia`), each feature under `/api/v1/{name}`, and a fallback for `/api/*` returning `ApiError` NotFound JSON. Adds `tower_http::trace::TraceLayer`.
  - `fn merged_openapi(features: &[Arc<dyn Feature>]) -> utoipa::openapi::OpenApi` (used by the server's `openapi` subcommand in Task 13).

- [ ] **Step 1:** Write failing tests in `tests/router.rs` (axum `oneshot`, state from `TestDb::migrated(Sqlite)`): `health_returns_ok_json`; `unknown_api_path_is_json_404` (`GET /api/v1/nope` → 404, `content-type: application/json`, body `error.code == "not_found"`); `feature_routes_are_nested_under_their_name` (a test feature `demo` with `GET /ping` is reachable at `/api/v1/demo/ping`); `openapi_merges_feature_paths` (the test feature's utoipa path appears as `/api/v1/demo/ping` in `/api/v1/openapi.json`); `internal_errors_hide_details` (handler returning an `Internal` error with message "secret" → body message `internal error`).
- [ ] **Step 2:** Run `cargo nextest run -p mydia-http`. Expected: FAIL.
- [ ] **Step 3:** Implement. Feature OpenAPI paths must be rewritten with the `/api/v1/{name}` prefix when merged so the document matches the served routes.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(http): Feature trait, API router, health, merged OpenAPI, error mapping"`.

### Task 10: `parity` inventory extraction

**Files:**
- Create: `parity/{Cargo.toml,src/main.rs,src/source.rs,src/surfaces/{mod.rs,graphql.rs,router.rs,tables.rs,jobs.rs,config.rs,integrations.rs}}`
- Create: `parity/tests/fixtures/` (small Elixir/SDL snippets), `parity/tests/surfaces.rs`
- Create: `parity/inventory.json` (generated, committed)

**Interfaces:**
- Consumes: `../mydia` git repository; `crates/kernel/db/baseline/sqlite.sql`.
- Produces:
  - `struct Surface { id: String, kind: SurfaceKind, source: String /* "path:line" in mydia */, owner_hint: String /* Elixir module or context used for slice mapping */ }`; `enum SurfaceKind { Gql, LibGql, Route, Page, Table, Job, Cron, Config, Integration }`.
  - ID formats (spec §7.1): `gql:<Type>.<field>` (Query/Mutation/Subscription root fields and every object/input field), `libgql:<Type>.<field>`, `route:<VERB> <full path>` (`FORWARD` for `forward`), `page:<full path>` (LiveView routes), `table:<name>`, `job:<Worker module>`, `cron:<schedule> <Worker module>[ <args json>]`, `config:<section>.<field>`, `integration:<area>:<name>` (areas `download_client`, `indexer`, `metadata`, `subtitle`).
  - `struct Source` reading files via `git show <commit>:<path>` so the mydia checkout's state does not matter.
  - CLI: `parity inventory --mydia <path> [--commit <sha>]` (commit defaults to `tracked_mydia_commit` from `parity/slices.toml`, introduced in Task 11; until then require `--commit`) writes `parity/inventory.json` sorted by id.
- Extraction rules:
  - `gql`/`libgql`: parse `priv/graphql/schema.graphql` / `library.graphql` with `async-graphql-parser`.
  - `route`/`page`: line-based parser of `lib/mydia_web/router.ex` tracking nested `scope "<prefix>"` blocks (`do`/`end` depth), `get|post|put|patch|delete|options|head "<path>", Controller, :action`, `live "<path>", Module, :action`, `forward "<path>", ...`. Owner hint: the controller or LiveView module.
  - `table`: `CREATE TABLE` names in the baseline `sqlite.sql`; owner hint from `schema "<table>"` found under `lib/mydia/<context>/` (context = first path segment).
  - `job`: modules with `use Oban.Worker` under `lib/`; `cron`: tuples in the `Oban.Plugins.Cron` `crontab:` list in `config/config.exs`.
  - `config`: `embeds_one :<section>` / `embeds_many :<section>` and nested `field :<name>` in `lib/mydia/config/schema.ex` and `lib/mydia/config/schema/*.ex`.
  - `integration`: `.ex` files directly under `lib/mydia/downloads/client/`, `lib/mydia/indexers/adapter/`, `lib/mydia/metadata/provider/`, `lib/mydia/subtitles/provider/`, minus a denylist kept in `parity/slices.toml` (`registry`, `error`, `helpers`, `http`, `failure_category`, `prowlarr_privacy`, `tvdb_cast_link`, and any other non-adapter module found when first run).

- [ ] **Step 1:** Write failing tests in `tests/surfaces.rs` against fixtures:
  - `router_resolves_nested_scopes` (fixture with `scope "/api/v1"` containing `get "/indexers"` and a nested `scope "/admin"` with `live "/users"` → `route:GET /api/v1/indexers`, `page:/api/v1/admin/users`).
  - `router_handles_forward_and_globs` (`forward "/", Absinthe.Plug` inside `scope "/api/graphql"` → `route:FORWARD /api/graphql`; `get "/player/*path"` kept verbatim).
  - `sdl_lists_root_and_object_fields` (fixture SDL with `type Query { movies: [Movie] }` and `type Movie { id: ID! }` → `gql:Query.movies`, `gql:Movie.id`).
  - `cron_entries_keep_args` (`{"0 * * * *", Mydia.Jobs.MovieSearch, args: %{"mode" => "all_monitored"}}` → `cron:0 * * * * Mydia.Jobs.MovieSearch {"mode":"all_monitored"}`).
  - `config_fields_are_dotted` (`embeds_one :server ... field :port` → `config:server.port`).
  - `table_owner_hint_comes_from_schema_context`.
- [ ] **Step 2:** Run `cargo nextest run -p mydia-parity`. Expected: FAIL.
- [ ] **Step 3:** Implement extraction and the `inventory` command.
- [ ] **Step 4:** Run tests. Expected: PASS.
- [ ] **Step 5:** Run `cargo run -p mydia-parity -- inventory --mydia ../mydia --commit 870a9ecb0`. Sanity-check counts against the source: `page:` entries equal the `live "` lines in `router.ex`; `job:` entries equal `rg -l "use Oban.Worker" lib | wc -l` (60 at the time of writing); `table:` entries equal the baseline's `CREATE TABLE` count. Fix the extractor until they match.
- [ ] **Step 6:** Commit tests, code and `parity/inventory.json`: `git commit -m "feat(parity): inventory every Elixir surface"`.

### Task 11: Slice map, ledger sync, check, report, roadmap

**Files:**
- Create: `parity/slices.toml`, `parity/src/{slices.rs,ledger.rs,check.rs,report.rs}`
- Create: `crates/kernel/PARITY.toml`, `crates/features/<slice>/PARITY.toml` for the 18 slices (generated)
- Create: `docs/plan/roadmap.md`, `docs/plan/parity.md` (generated)
- Modify: `.github/workflows/ci.yml`
- Test: `parity/tests/{ledger.rs,check.rs}`

**Interfaces:**
- Consumes: `Surface`, `inventory.json` (Task 10); nextest JUnit (`target/nextest/ci/junit.xml`).
- Produces:
  - `parity/slices.toml`: `tracked_mydia_commit = "870a9ecb0"`; `[contexts]` (Elixir context → slice or `"kernel"`, from spec §3.3); `[modules]` (owner-hint module or prefix → slice, for controllers, LiveViews, workers and GraphQL types whose context does not decide it); `[ids]` (exact id → slice overrides); `[dropped]` (context or module → reason; `ratchet`, `dead_code`, `perf`, `demo` start here, each with a reason confirmed while mapping); `[integrations] deny = [...]`.
  - Ledger file format exactly as spec §7.2 (`[meta] tracked_mydia_commit`, `[[entry]] id status evidence notes`). Evidence strings are `"<junit classname>::<junit testcase name>"` as nextest writes them.
  - CLI: `parity sync` (assigns every inventory surface to a slice; writes/updates each `PARITY.toml`: adds missing as `todo`, removes ids no longer in the inventory, preserves status/evidence/notes of existing entries, writes `dropped` entries with the reason from `[dropped]`; fails listing any unassigned surface); `parity check [--junit <path>]`; `parity report` (writes `docs/plan/parity.md`: one table of slice × status counts, one of surface kind × status counts, percent `verified` per slice).
  - `check` fails when: a ledger differs from what `sync` would produce; an entry is `verified` with empty `evidence`; with `--junit`, any evidence test is absent from the JUnit file or present with a `<failure>`, `<error>` or `<skipped>` child; a `dropped` entry has empty `notes`; `[meta] tracked_mydia_commit` differs from `slices.toml`.

- [ ] **Step 1:** Write failing tests:
  - `ledger.rs::sync_preserves_existing_status` (entry `verified` with evidence survives a sync), `sync_adds_new_as_todo`, `sync_removes_vanished_ids`, `sync_fails_on_unassigned_surface` (error lists the id).
  - `check.rs::verified_without_evidence_fails`, `evidence_missing_from_junit_fails`, `evidence_failed_in_junit_fails`, `evidence_skipped_in_junit_fails`, `evidence_passed_in_junit_ok`, `dropped_without_reason_fails`, `stale_ledger_fails`.
- [ ] **Step 2:** Run `cargo nextest run -p mydia-parity`. Expected: FAIL.
- [ ] **Step 3:** Implement `slices.rs`, `ledger.rs`, `check.rs`, `report.rs` and the three commands.
- [ ] **Step 4:** Run tests. Expected: PASS.
- [ ] **Step 5:** Write `parity/slices.toml` from spec §3.3, then iterate `cargo run -p mydia-parity -- sync` until no surface is unassigned. This finalizes the slice map: if a context's surfaces clearly belong to a different slice than §3.3 proposes, map them where they belong and note the change in `docs/plan/roadmap.md`.
- [ ] **Step 6:** Run `cargo run -p mydia-parity -- report`. Expected: `docs/plan/parity.md` shows every surface `todo` or `dropped`.
- [ ] **Step 7:** Write `docs/plan/roadmap.md`: the phases from spec §9 with their slices, exit criteria, and a "Current" marker on Phase 0; link `parity.md` for numbers.
- [ ] **Step 8:** Add CI job `parity` (needs `rust`): download the `junit` artifact, run `parity check --junit junit.xml`. Add CI job `parity-inventory`: checkout `getmydia/mydia` at `tracked_mydia_commit` into `../mydia`, run `parity inventory`, fail if `git diff --exit-code parity/inventory.json`.
- [ ] **Step 9:** Commit: `git commit -m "feat(parity): slice map, ledgers, check, report, roadmap"`.

### Task 12: Slice skeleton crates with generated entities

**Files:**
- Create: `crates/features/<slice>/{Cargo.toml,src/lib.rs,src/entities/mod.rs,src/entities/<table>.rs…,AGENTS.md}` for the 18 slices (PARITY.toml exists from Task 11)
- Create: `crates/kernel/db/src/entities/` for tables mapped to `kernel` (e.g. `events`, `oban_jobs`)
- Test: `crates/features/<slice>/tests/entities.rs` (one per slice that owns tables)

**Interfaces:**
- Consumes: `Feature` (Task 9), codecs (Task 5), `TestDb::migrated` (Task 6), table→slice assignments from the slice ledgers (`table:` entries).
- Produces: crate `mydia-<slice>` (directory name with `_` kept; package name uses `-`, e.g. `mydia-remote-access`) exporting `pub struct <Slice>Feature;` implementing `Feature` with `name()` equal to the slice name (`remote_access` → `"remote-access"` for the URL segment), no routes yet, and `pub mod entities` containing that slice's tables. Slices depend only on kernel crates in this phase.

- [ ] **Step 1:** Generate entities: build a scratch SQLite DB with `TestDb`-equivalent baseline install (or a small `cargo run -p mydia-db --example install-baseline <path>`), then `sea-orm-cli generate entity -u sqlite://<path> --entity-format dense -o <scratch>`. Move each table's file into the owning slice's `src/entities/`. Replace generated field types with the Task 5 codecs wherever the column is an Elixir `binary_id`, `utc_datetime`, `utc_datetime_usec`, `naive_datetime` or `map` (look up the column's Ecto type in the `schema "<table>"` block under `../mydia/lib`). Cross-slice relations are removed from entities (slices do not import each other's entities); keep relations within a slice.
- [ ] **Step 2:** For each slice that owns tables, write the test `entities_load_from_baseline` that, on every backend, inserts one row per owned table through its entity with all non-null columns set (respecting FK order within the slice; for FKs into another slice's table insert the parent row with raw SQL) and reads it back equal. Run `cargo nextest run --workspace`. Expected: FAIL where codecs or types are wrong; fix the entity types until PASS on both backends.
- [ ] **Step 3:** Write each slice's `AGENTS.md`: what the slice owns (Elixir contexts from `slices.toml`, its tables), its public API (none yet), where its tests and ledger are.
- [ ] **Step 4:** Run `cargo clippy --workspace --all-targets -- -D warnings` and `cargo run -p mydia-parity -- check`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat: slice skeleton crates with entities generated from the baseline"`.

### Task 13: `mydia` server binary

**Files:**
- Create: `crates/server/{Cargo.toml,build.rs,src/main.rs,src/lib.rs,src/features.rs,src/spa.rs}`
- Test: `crates/server/tests/boot.rs`, `crates/server/tests/spa.rs`

**Interfaces:**
- Consumes: everything above; `web/dist` from Task 14 (until Task 14 lands, `build.rs` creates a placeholder `web/dist/index.html` if missing so the crate builds).
- Produces:
  - Binary `mydia` with subcommands (clap): `serve` (default) with `--config <path>`; `openapi` (prints the merged OpenAPI JSON to stdout; used by the SPA's client generation).
  - `fn features() -> Vec<Arc<dyn Feature>>` in `src/features.rs` listing all 18 slices.
  - `async fn run(opts: LoadOptions, shutdown: impl Future<Output = ()>) -> Result<BoundServer, BootError>` in `lib.rs`; `BoundServer { addr: SocketAddr, handle: JoinHandle<..> }`. Boot order: `load_bootstrap` → `connect` → `migrate(db, all feature migrations)` → `load` (full config) → `AppState` → `api_router` + SPA → bind `server.host:server.port` (port `0` allowed for tests) → log one line with the address and the `MigrateOutcome`.
  - SPA serving (`spa.rs`, `rust-embed` over `web/dist`): exact asset path → the asset with `cache-control: public, max-age=31536000, immutable` for files under `assets/` and `no-cache` otherwise; any other non-`/api` GET with `accept` containing `text/html` → `index.html` with `cache-control: no-cache`; `/api/*` never falls through to the SPA.

- [ ] **Step 1:** Write failing tests in `tests/boot.rs`, each on every backend (server bound to port 0, env injected through `LoadOptions.env`):
  - `boots_on_empty_database_and_installs_baseline` → `GET /api/v1/health` 200.
  - `boots_on_elixir_database_and_adopts_it` (DB prepared by executing the baseline SQL directly) → health 200 and `mydia_migrations` contains `00000000000000_baseline`.
  - `refuses_to_boot_on_older_elixir_database` → `run` returns `BootError` whose message contains the found version and the required version.
  - `openapi_subcommand_prints_valid_json` (runs the binary via `assert_cmd`; output parses and contains `/api/v1/health`).
- [ ] **Step 2:** Write failing tests in `tests/spa.rs`: `client_route_refresh_serves_index` (`GET /admin/indexers` with `accept: text/html` → 200, `no-cache`, body contains `<div id="root">`); `unknown_api_path_is_not_the_spa` (`GET /api/v1/nope` → 404 JSON); `hashed_assets_are_immutable` (an asset under `assets/` → `immutable`).
- [ ] **Step 3:** Run `cargo nextest run -p mydia-server`. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run on both backends. Expected: PASS.
- [ ] **Step 6:** Manual check against a real install copy: `cp ../mydia/mydia_dev.db $SCRATCH/real.db && DATABASE_PATH=$SCRATCH/real.db cargo run -p mydia-server -- serve`. That DB is at Elixir version `20261011110156`, older than the baseline, so the expected result is the `ElixirSchemaTooOld` message naming `20261011110156` and the baseline. Then bring a copy up to date with the Elixir app (`cd ../mydia && DATABASE_PATH=$SCRATCH/real.db mix ecto.migrate`) and run again: expected `Adopted`, health 200.
- [ ] **Step 7:** Commit: `git commit -m "feat(server): mydia binary boots, adopts Elixir databases, serves API and SPA"`.

### Task 14: React SPA skeleton, embedded

**Files:**
- Create: `web/{package.json,pnpm-lock.yaml,tsconfig.json,vite.config.ts,index.html,playwright.config.ts}`
- Create: `web/src/{main.tsx,router.tsx,api/client.ts,api/schema.d.ts (generated),styles/app.css,styles/themes/*.ts}`
- Create: `web/src/features/system/HealthPage.tsx`, `web/src/app/{Shell.tsx,NotFound.tsx}`
- Test: `web/src/features/system/HealthPage.test.tsx`, `web/e2e/smoke.spec.ts`
- Modify: `.github/workflows/ci.yml`, `AGENTS.md`

**Interfaces:**
- Consumes: `mydia openapi` (Task 13), `GET /api/v1/health` (Task 9), SPA serving (Task 13).
- Produces:
  - Scripts: `pnpm dev` (Vite, proxies `/api` to `http://localhost:4000`), `pnpm build` (to `web/dist`, hashed files under `dist/assets/`), `pnpm gen:api` (`cargo run -q -p mydia-server -- openapi > openapi.json && openapi-typescript openapi.json -o src/api/schema.d.ts`), `pnpm test` (Vitest), `pnpm e2e` (Playwright against `cargo run -p mydia-server` on a temp SQLite DB).
  - `src/api/client.ts`: `export const api = createClient<paths>({ baseUrl: "/" })` (openapi-fetch); every API call in the SPA goes through `api` with TanStack Query.
  - Router (TanStack Router, code-based): `/` → `Shell` with `HealthPage` (shows "Server OK, version X" from `/api/v1/health`); `*` → `NotFound`. Feature routes live in `src/features/<slice>/routes.tsx` and are registered in `router.tsx`.
  - Styling: Tailwind 4 + daisyUI 5 configured in `styles/app.css` as in `../mydia/assets/css/app.css`; copy `mydiaTheme.ts` and the three `catppuccinTheme.*.ts` files from `../mydia/assets/css/` into `styles/themes/`.

- [ ] **Step 1:** Scaffold with Vite's React + TypeScript template; add dependencies: `@tanstack/react-router`, `@tanstack/react-query`, `openapi-fetch`, dev: `openapi-typescript`, `tailwindcss@^4.3`, `@tailwindcss/vite`, `daisyui@^5.8`, `vitest`, `@testing-library/react`, `jsdom`, `@playwright/test`.
- [ ] **Step 2:** Write failing test `HealthPage.test.tsx::shows_server_version` (mock `fetch` for `/api/v1/health` returning `{"status":"ok","version":"0.1.0"}`; page shows `0.1.0`) and `e2e/smoke.spec.ts::app_loads_and_reports_health` (visit `/`, see "Server OK"; visit `/admin/indexers` directly, see the NotFound page rendered by the SPA, not a server 404).
- [ ] **Step 3:** Run `pnpm gen:api && pnpm test`. Expected: FAIL.
- [ ] **Step 4:** Implement router, shell, health page, theming.
- [ ] **Step 5:** Run `pnpm test && pnpm build && pnpm e2e`. Expected: PASS.
- [ ] **Step 6:** Remove the placeholder logic in `crates/server/build.rs` that creates `web/dist/index.html`; instead fail the build with a clear message ("run `pnpm -C web build`") when `web/dist` is missing in release builds, keeping the placeholder for debug builds.
- [ ] **Step 7:** Add CI job `web` (needs `rust`): `pnpm install --frozen-lockfile`, `pnpm gen:api`, `git diff --exit-code web/src/api/schema.d.ts` (generated client must be committed and current), `pnpm test`, `pnpm build`, `pnpm exec playwright install --with-deps chromium`, `pnpm e2e`. Make the `rust` job's release build depend on `web/dist` from this job's artifact.
- [ ] **Step 8:** Add an SPA section to `AGENTS.md` (feature folders mirror slices; API only through generated `api` client; regenerate with `pnpm gen:api` after changing Rust handlers).
- [ ] **Step 9:** Commit: `git commit -m "feat(web): React SPA skeleton with generated API client, embedded in the binary"`.

### Task 15: Jobs decision record

**Files:**
- Create: `docs/decisions/0001-jobs.md`

**Interfaces:**
- Produces: a decision (`apalis` or in-house) and the requirements the follow-up jobs plan implements.

- [ ] **Step 1:** Inventory the Oban semantics mydia uses, citing files: the 15 queues and their concurrency (from `config/config.exs` Oban `queues:`), the cron entries (from the `job:`/`cron:` ledger entries), every distinct `unique:` option (period, `keys`, `fields`, `states`, `:infinity`), `max_attempts`/backoff overrides, `Oban.Plugins.Pruner` max age (`OBAN_MAX_AGE_DAYS`), `Oban.Plugins.Lifeline` rescue, `Oban.Engines.Lite` vs `Basic` per backend, and how `/admin/jobs` (`JobsLive.Index`) reads job state.
- [ ] **Step 2:** For each requirement, record whether `apalis` (current release) supports it on both SQLite and Postgres, with a link to its docs or source.
- [ ] **Step 3:** Decide. Also decide whether the jobs table is the existing `oban_jobs` (keeps in-flight jobs across adoption and lets `/admin/jobs` keep its data model) or a new table as the spec currently says; if the decision is `oban_jobs`, note that spec §3.4 needs updating and update it in the same commit.
- [ ] **Step 4:** Commit: `git commit -m "docs: decide the jobs implementation"`. The jobs crate itself gets its own plan, written from this record.

---

## Phase 0 exit check

- [ ] `cargo nextest run --workspace` passes with `MYDIA_TEST_POSTGRES_URL` set and `MYDIA_REQUIRE_POSTGRES=1`.
- [ ] `pnpm -C web test && pnpm -C web e2e` pass.
- [ ] `parity check --junit target/nextest/ci/junit.xml` passes; `docs/plan/parity.md` lists every surface as `todo` or `dropped`.
- [ ] Task 13 Step 6 manual check done on an up-to-date copy of a real SQLite install, and once against a Postgres database migrated by Elixir (`scripts/capture-baseline.sh` leaves instructions for producing one).
- [ ] `docs/plan/roadmap.md` marks Phase 0 done and Phase 1 current.

# mydia-relay Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build `mydia-relay`, a Rust drop-in replacement for the Elixir metadata relay that runs on its SQLite file, files and Redis unchanged.

**Architecture:** One binary crate `crates/relay` (axum), one module per relay area, using `mydia-core` and `mydia-db` from the kernel. Behaviour comes from the Elixir relay at the pinned commit; each task ports named Elixir modules and their ExUnit tests. A patched Elixir relay and a fake upstream make a differential replay possible.

**Tech Stack:** Rust (workspace toolchain), axum 0.8, tokio, reqwest 0.13 (rustls + ring), redis (tokio-comp), SeaORM 2 on SQLite via `mydia-db`, askama, lettre, ed25519-dalek, flate2, zip, ipnet.

**Spec:** `docs/superpowers/specs/2026-12-16-metadata-relay-rust-design.md`

## Global Constraints

- Elixir source of truth: `~/Code/mydia/metadata-relay` at `870a9ecb0cb0cb7f12e7ce36cb91b835d1080051` (`parity/relay/COMMIT`). Read Elixir files with `git -C <mydia> show 870a9ecb0:metadata-relay/<path>`, never the working tree. Every value (TTL, limit, status, message, header, metric name) is copied from there.
- Package `mydia-relay`, binary `mydia-relay`, directory `crates/relay`, listed explicitly in the workspace `members`.
- Kernel dependencies: `mydia-core` and `mydia-db` only. No `mydia-net`, `mydia-http`, `mydia-config` or feature crates.
- Every env var keeps its Elixir name, default and blank handling (`get_non_blank`: blank means unset). `MYDIA_RELAY_ENV` (`prod`/`dev`/`test`, default `dev`) replaces the Mix env.
- Test-only upstream overrides: `RELAY_UPSTREAM_TMDB_URL`, `RELAY_UPSTREAM_TVDB_URL`, `RELAY_UPSTREAM_MUSICBRAINZ_URL`, `RELAY_UPSTREAM_COVERART_URL`, `RELAY_UPSTREAM_OPENLIBRARY_URL`, `RELAY_UPSTREAM_SUBDL_API_URL`, `RELAY_UPSTREAM_SUBDL_DL_URL`, `RELAY_UPSTREAM_GITHUB_URL`.
- Persisted bytes match Elixir: SQLite encodings via `mydia-db` types, file layouts, Redis keys `metadata_relay:<key>` (ETF values) and `pairing:<CODE>` / `pairing:v2:<key>` (raw strings).
- Upstream bodies are relayed and cached as raw bytes, never re-encoded.
- Every response is `cache-control: private, no-store` unless the cache layer or `/client-config` marks it `public`.
- Request bodies are never logged.
- Every error enum implements `mydia_core::error::Classify`; time comes from `mydia_core::clock::Clock`.
- Each ported ExUnit test becomes a Rust test named `<elixir file stem>__<test name in snake_case>`, in `crates/relay/tests/<area>.rs`. A test that cannot apply goes in `parity/relay/skipped-tests.txt` as `<file>:<test name>: <reason>`.
- Checks for every task: `cargo nextest run -p mydia-relay`, `cargo clippy -p mydia-relay --all-targets -- -D warnings`, `cargo fmt --check`.

## Review Focus

1. **Redis down mid-run** (not just absent at boot): cache reads and writes and pairing must fall back to memory, never answer 500. Pinned in Task 5 (`redis_failure_falls_back_to_memory`) and Task 14 (`pairing_survives_redis_outage`).
2. **Elixir rollback reading Rust-written data**: ETF values and SQLite rows Rust writes must be what Elixir writes. Pinned in Task 4 (`encode_matches_elixir_bytes`) and Task 3 (`rust_rows_match_elixir_fixture`).
3. **Large or hostile bodies**: an over-limit gzip player log, a gzip bomb, a backup slot over 4 MiB, a truncated body. These must answer with Elixir's status without buffering unbounded memory. Pinned in Task 15 (`gzip_bomb_is_rejected_within_limit`) and Task 18 (`slot_over_limit_is_413_without_reading_all`).
4. **Upstream anomalies** (an HTML interstitial on 200, a timeout, a non-JSON body) must never be cached as a success. Pinned in Task 9 (`non_2xx_and_errors_are_not_cached`) and Task 13 (`subdl_anomaly_is_error_not_empty`).
5. **Shutdown during work** (SIGTERM during a sweep or a slot write): no half-written file is left under a final name. Pinned in Task 7 (`shutdown_cancels_jobs_and_drains`) and Task 17 (`write_is_tmp_then_rename`).

---

## File Structure

```
crates/relay/
  Cargo.toml
  PARITY.toml                      routes and jobs with evidence tests
  baseline/sqlite.sql              schema at the pin (captured, Task 2)
  assets/app.css                   Elixir-compiled CSS at the pin
  templates/*.html                 askama templates (Tasks 22-24)
  src/
    main.rs                        boot: config, db, redis, state, jobs, serve
    lib.rs                         pub mods; `build_app(state) -> Router`
    config.rs                      Config::from_env
    state.rs                       AppState
    jobs.rs                        periodic task runner with shutdown
    db/{mod.rs,schema.rs,entities/*.rs}
    ops/{mod.rs,client_ip.rs,trusted_proxy.rs,rate_limit.rs,metrics.rs,middleware.rs,routes.rs}
    cache/{mod.rs,etf.rs,in_memory.rs,redis.rs,ttl.rs,settling.rs,layer.rs}
    upstream.rs                    reqwest clients per upstream
    proxy/{mod.rs,tmdb.rs,tvdb.rs,tvdb_auth.rs,music.rs,openlibrary.rs,proxy_rate_limit.rs}
    subtitles/{mod.rs,client.rs,file_id.rs,archive.rs,handler.rs}
    pairing/{mod.rs,handler.rs}
    player_logs/{mod.rs,ingest.rs,store.rs,query.rs,report_budget.rs,sweeper.rs,handler.rs}
    ingest_rejection.rs
    backup/{mod.rs,auth.rs,store.rs,rules.rs,handler.rs,sweeper.rs}
    feedback/{mod.rs,notifier.rs}
    crashes.rs
    update_check/{mod.rs,releases.rs}
    client_config.rs
    dashboard/{mod.rs,auth.rs,csrf.rs,assets.rs,logs_raw.rs,feedback.rs,installs.rs,logs.rs,errors.rs}
  tests/
    support/mod.rs                 TestRelay, UpstreamStub, fixtures loader
    fixtures/                      elixir.db, etf/*.bin, upstream bodies
    <area>.rs                      one per area
parity/relay/{COMMIT,routes.txt,skipped-tests.txt,replay.patch,upstream/}
parity/replay/relay.toml
scripts/{relay-fixtures.sh,gen-relay-fixtures.exs,relay-routes.sh,relay-replay.sh,relay-css.sh}
Dockerfile.relay
.github/workflows/relay-release.yml
docs/relay/cutover.md
```

## Shared interfaces (defined in Tasks 1–7, used everywhere)

```rust
// config.rs
pub enum RelayEnv { Prod, Dev, Test }
pub struct Config { /* one field per env var, typed; see Task 1 */ }
impl Config { pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Config, ConfigError>; }

// state.rs
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: mydia_db::Db,
    pub cache: Arc<cache::Cache>,
    pub redis: Option<cache::redis::RedisHandle>,
    pub clock: Arc<dyn mydia_core::clock::Clock>,
    pub upstreams: Arc<upstream::Upstreams>,
    pub metrics: Arc<ops::metrics::Metrics>,
    pub rate_limiter: Arc<ops::rate_limit::RateLimiter>,
}

// cache/mod.rs
pub struct CachedResponse { pub status: u16, pub headers: Vec<(Vec<u8>, Vec<u8>)>, pub body: bytes::Bytes, pub ttl_ms: u64, pub stored_at_ms: i64 }
#[async_trait] pub trait CacheAdapter: Send + Sync {
    async fn get(&self, key: &str) -> Option<CachedResponse>;
    async fn put(&self, key: &str, value: &CachedResponse, ttl: Duration);
    async fn clear(&self);
    async fn stats(&self) -> serde_json::Value;
}
pub struct Cache { /* primary adapter + in-memory fallback */ }
impl Cache {
    pub fn build_key(method: &str, path: &str, query: &str) -> String;   // "GET:/p:q"
    pub async fn get(&self, key: &str) -> Option<CachedResponse>;
    pub async fn put(&self, key: &str, value: &CachedResponse, ttl: Option<Duration>); // None = ttl::auto_ttl(key)
}

// tests/support/mod.rs
pub struct TestRelay { pub state: AppState, pub dir: tempfile::TempDir, pub upstream: UpstreamStub }
impl TestRelay {
    pub async fn new() -> TestRelay;                          // env Test, temp SQLite, no Redis
    pub async fn with_env(vars: &[(&str, &str)]) -> TestRelay;
    pub async fn request(&self, req: http::Request<axum::body::Body>) -> TestResponse;
    pub async fn get(&self, path: &str) -> TestResponse;
}
pub struct UpstreamStub { /* axum server on 127.0.0.1:0 */ }
impl UpstreamStub {
    pub fn url(&self) -> String;
    pub fn on(&self, method: &str, path: &str, status: u16, body: impl Into<Bytes>);   // exact path+query match
    pub fn on_fn(&self, method: &str, path: &str, f: impl Fn(&RecordedRequest) -> (u16, Vec<(String,String)>, Bytes) + Send + Sync + 'static);
    pub fn requests(&self) -> Vec<RecordedRequest>;          // method, path_and_query, headers, body
}
```

---

### Task 1: Crate scaffold, pin and configuration

**Files:**
- Create: `crates/relay/Cargo.toml`, `crates/relay/src/{main.rs,lib.rs,config.rs}`, `crates/relay/tests/config.rs`, `parity/relay/COMMIT`, `parity/relay/skipped-tests.txt`, `scripts/relay-routes.sh`, `parity/relay/routes.txt`
- Modify: `Cargo.toml` (members; add workspace deps `redis`, `askama`, `lettre`, `ed25519-dalek`, `flate2`, `zip`, `ipnet`, `bytes`, `reqwest`)

**Interfaces:**
- Produces: `Config`, `RelayEnv`, `ConfigError` (Classify), fields named after the env vars in snake case (`port: u16`, `sqlite_db_path: PathBuf`, `redis_url: Option<String>`, `dashboard_username/password: String`, `tmdb_api_key`, `tvdb_api_key`, `subdl_api_key: Option<String>`, `rendezvous_master_pepper: Option<String>`, `client_config_relays: Option<String>`, `proxy_rate_limit_enabled: bool`, `trusted_proxy_cidrs: Vec<ipnet::IpNet>`, `backup_address_limits: bool`, `player_logs_dir: PathBuf`, `player_logs_max_bytes: u64`, `player_logs_report_budget_bytes: u64`, `backup_dir: PathBuf`, `backup_max_bytes: u64`, `backup_max_vaults: u64`, `feedback: Option<FeedbackMail>`, `upstream: UpstreamUrls`, `env: RelayEnv`).

- [ ] **Step 1:** Write `parity/relay/COMMIT` (the full pin hash) and `scripts/relay-routes.sh <mydia-repo>`, which greps the pinned `router.ex`, `backup/handler.ex` and `metadata_relay_web/router.ex` (as in the spec's §2) into sorted `METHOD PATH` lines. Run it; commit `parity/relay/routes.txt`.
- [ ] **Step 2:** Port `config_test.exs` and `client_config_env_test.exs` (config parts) into `tests/config.rs`, plus:

```rust
#[test] fn prod_requires_dashboard_credentials() { /* MYDIA_RELAY_ENV=prod, no DASHBOARD_USERNAME → Err naming it */ }
#[test] fn prod_requires_rendezvous_pepper() { /* → Err "RENDEZVOUS_MASTER_PEPPER not set" */ }
#[test] fn prod_feedback_email_requires_smtp_host() { /* → Err "SMTP_HOST must be set when FEEDBACK_EMAIL_TO is configured" */ }
#[test] fn dev_defaults() { /* port 4001, sqlite ./metadata_relay.db, admin/admin, player_logs_dir = <db dir>/player_logs, max 2_147_483_648, budget 268_435_456, backup 10_737_418_240 / 100_000 */ }
#[test] fn blank_and_invalid_numbers_fall_back() { /* PLAYER_LOGS_MAX_BYTES="" and "-3" and "12x" → default */ }
#[test] fn rate_limit_flag_accepts_1_true_yes_on_only() {}
#[test] fn trusted_proxy_cidrs_replace_default() {}
```

- [ ] **Step 3:** Run `cargo nextest run -p mydia-relay --test config`: FAIL (no crate).
- [ ] **Step 4:** Implement `Config::from_env` from `config/runtime.exs`, `MetadataRelay.Config` and `TrustedProxy`'s default list. `main.rs` reads `std::env::var`, prints a `ConfigError` and exits 1.
- [ ] **Step 5:** Run the tests: PASS. Commit `feat(relay): crate scaffold, pin and configuration`.

### Task 2: Elixir fixture capture

**Files:**
- Create: `scripts/relay-fixtures.sh`, `scripts/gen-relay-fixtures.exs`, `crates/relay/baseline/sqlite.sql`, `crates/relay/tests/fixtures/elixir.db`, `crates/relay/tests/fixtures/etf/*.bin`, `crates/relay/tests/fixtures/etf/cases.json`

**Interfaces:**
- Produces: the fixture files Tasks 3, 4 and 20 assert against. `cases.json` is `[{"name": str, "term": {"status": int, "headers": [[str, str]], "body_b64": str}, "file": "etf/<name>.bin"}]`.

- [ ] **Step 1:** `scripts/relay-fixtures.sh <mydia-repo>` makes a `git worktree` at `parity/relay/COMMIT` in a temp dir, runs `mix deps.get`, and runs `MIX_ENV=test mix run scripts/gen-relay-fixtures.exs <out>` there with `SQLITE_DB_PATH=<tmp>/fixture.db`. Then it removes the worktree.
- [ ] **Step 2:** `gen-relay-fixtures.exs`:
  - runs the migrations, then writes `sqlite3 .schema` plus `schema_migrations` and `error_tracker_meta` inserts to `baseline/sqlite.sql`;
  - inserts one row per table with every column non-null, through the Elixir contexts: `Feedback.submit`, `PlayerLogs` ingest, `UpdateCheck.record`, `Backup.create_vault`, and `ErrorTracker.report` for a crash report with context and stacktrace;
  - copies the database to `elixir.db`;
  - writes ETF cases (empty headers, empty body, a status of 299, a 300 KB body, UTF-8 header values, a `status` above 255 so the encoding needs `INTEGER_EXT`) as `term_to_binary` output.
- [ ] **Step 3:** Run it; check that `sqlite3 elixir.db 'select count(*) from feedback_submissions'` is 1 and that `cases.json` lists six files. Commit `test(relay): capture Elixir fixtures at the pin`.

### Task 3: Database schema and entities

**Files:**
- Create: `crates/relay/src/db/{mod.rs,schema.rs}`, `crates/relay/src/db/entities/{feedback_submissions,player_log_devices,player_log_chunks,player_log_reports,update_checks,backup_vaults,backup_members,backup_slots,error_tracker_errors,error_tracker_occurrences,error_tracker_meta}.rs` (backup table names exactly as in `baseline/sqlite.sql`)
- Test: `crates/relay/tests/db.rs`

**Interfaces:**
- Consumes: `mydia_db::{connect, DbConfig, Db}`, `mydia_db::types::{DbUuid, UtcSeconds, UtcMicros, DbDate, JsonMap}`.
- Produces: `pub async fn open(cfg: &Config) -> Result<Db, SchemaError>` (connect with WAL, pool 5, then `ensure_schema`); `pub async fn ensure_schema(db: &Db) -> Result<SchemaOutcome, SchemaError>` where `SchemaOutcome = Installed | Adopted`; `SchemaError::{Missing(Vec<i64>), Unknown(Vec<i64>), Db(DbError)}`; one SeaORM entity module per table.

This is SQLite only, with no feature-migration ledger. Like mydia-db's `migrate`, it runs every check inside one write transaction before any DDL.

- [ ] **Step 1: Tests**

```rust
#[tokio::test] async fn empty_file_gets_baseline() { /* Installed; schema_migrations has every version in baseline; error_tracker_meta has V05 */ }
#[tokio::test] async fn elixir_db_is_adopted() { /* copy fixtures/elixir.db → Adopted, nothing changed (file hash before == after minus WAL) */ }
#[tokio::test] async fn older_db_is_refused() { /* delete newest version row → Err(Missing([20261114213531])) and schema untouched */ }
#[tokio::test] async fn newer_db_is_refused() { /* insert 20991231000000 → Err(Unknown([20991231000000])) */ }
#[tokio::test] async fn elixir_rows_decode() { /* every entity reads its fixture row; spot-check one field per column type */ }
#[tokio::test] async fn rust_rows_match_elixir_fixture() { /* insert the decoded rows into a fresh baseline DB via the entities; SELECT * of both DBs equal as raw SQLite values (text vs integer vs blob) */ }
```

- [ ] **Step 2:** Run: FAIL. **Step 3:** Implement. Pick each column's `mydia-db` type from how the column appears in `elixir.db` (for example `utc_datetime` → `UtcSeconds`, ErrorTracker `utc_datetime_usec` → `UtcMicros`).
- [ ] **Step 4:** Run: PASS. Commit `feat(relay): SQLite baseline and entities`.

### Task 4: ETF codec

**Files:** Create `crates/relay/src/cache/etf.rs`. Test: `crates/relay/tests/etf.rs`.

**Interfaces:**
- Produces: `pub fn encode(v: &CachedResponse) -> Vec<u8>`; `pub fn decode(bytes: &[u8]) -> Option<CachedResponse>`.

- [ ] **Step 1: Tests**

```rust
#[test] fn decode_matches_elixir_cases() { /* for each cases.json entry: decode(bin) == term */ }
#[test] fn encode_matches_elixir_bytes() { /* encode(term) == bin, byte for byte */ }
#[test] fn rejects_other_terms() { /* version byte != 131, compressed (tag 80), a map with an extra key, a pid → None */ }
#[test] fn rejects_truncated_input() { /* every prefix of a valid bin → None, no panic */ }
```

- [ ] **Step 2:** Run: FAIL.
- [ ] **Step 3:** Implement exactly the tags listed in spec §4.3. Map keys are written in the order `term_to_binary` produced them in the fixtures (atoms sort as `body`, `headers`, `status`). Each header is a 2-tuple of binaries. A list is `LIST_EXT`, then `NIL_EXT`; an empty list is `NIL_EXT` alone.
- [ ] **Step 4:** Run: PASS. Commit `feat(relay): ETF codec for cached responses`.

### Task 5: Dev-shell Redis and the cache adapters

**Files:**
- Modify: `flake.nix` (add `redis`), `scripts/dev-env` (start `redis-server --port $((PORT+3)) --save '' --dir .dev/redis --daemonize yes` when not running, then export `MYDIA_TEST_REDIS_URL=redis://127.0.0.1:$((PORT+3))`; unset it with a warning if the start fails), `scripts/dev-pg gc` (also stop the Redis servers of deleted worktrees), `AGENTS.md` (Dev environment: one line on the Redis server), `scripts/test-dev-env.sh` (a redis case)
- Create: `crates/relay/src/cache/{mod.rs,in_memory.rs,redis.rs,ttl.rs,settling.rs}`
- Test: `crates/relay/tests/cache.rs`

**Interfaces:**
- Produces: `CacheAdapter`, `Cache`, `CachedResponse` (see Shared interfaces); `redis::RedisHandle` (a cloneable `redis::aio::ConnectionManager` wrapper with `parse_url(&str) -> Result<RedisOpts, ()>`, plus `get_raw`, `setex_raw`, `del` for pairing); `ttl::auto_ttl(key: &str) -> Duration`; `settling::ttl(key: &str, body: &[u8], today: NaiveDate) -> Option<Duration>`; `Cache::new(primary: Option<RedisHandle>) -> Cache`.

- [ ] **Step 1:** Port `cache_test.exs`, `cache/in_memory_test.exs`, `cache/redis_test.exs` and `cache/settling_test.exs`. Redis tests skip when `MYDIA_TEST_REDIS_URL` is unset, unless `MYDIA_REQUIRE_REDIS=1`, which panics instead. Each Redis test uses its own key prefix and cleans up after itself. Add:

```rust
#[tokio::test] async fn redis_value_is_elixir_etf() { /* put via Cache, GET raw metadata_relay:<key> == etf::encode(..) */ }
#[tokio::test] async fn redis_failure_falls_back_to_memory() { /* handle to a closed port: put then get returns the value from memory; no panic, no error */ }
#[test] fn parse_redis_url_cases() { /* redis://:pw@h:1, rediss://u:pw@h, redis://h (port 6379), http://h → Err */ }
```

- [ ] **Step 2:** Run: FAIL. **Step 3:** Implement from `Cache`, `Cache.InMemory` (TTL and LRU size limit as Elixir), `Cache.Redis` (prefix `metadata_relay:`, `SETEX` in seconds, `clear` by `SCAN` + `DEL`) and `Cache.Settling`. `Cache` uses Redis when it's set and falls back to the in-memory adapter on any Redis error.
- [ ] **Step 4:** Run with Redis up: PASS. Commit `feat(relay): cache adapters and dev-shell Redis`.

### Task 6: Test harness and upstream clients

**Files:** Create `crates/relay/src/{state.rs,upstream.rs}`, `crates/relay/tests/support/mod.rs`. Test: `crates/relay/tests/upstream.rs`.

**Interfaces:**
- Produces: `AppState`, `TestRelay`, `UpstreamStub` (see Shared interfaces); `upstream::Upstreams { tmdb, tvdb, musicbrainz, coverart, openlibrary, subdl_api, subdl_dl, github: Upstream }`; `Upstream::get(&self, path: &str, query: &[(String, String)], headers: HeaderMap) -> Result<UpstreamReply, UpstreamError>`, with `UpstreamReply { status: u16, headers: HeaderMap, body: Bytes }`. Each `Upstream` holds its base URL (production default or `RELAY_UPSTREAM_*`), timeout, retry policy and User-Agent, copied from the matching Elixir client and `Req` defaults.

- [ ] **Step 1: Tests**

```rust
#[tokio::test] async fn override_urls_are_used() { /* stub url via RELAY_UPSTREAM_TMDB_URL; tmdb.get("/movie/1") hits stub path /movie/1 */ }
#[tokio::test] async fn default_urls_are_production() { /* Config without overrides: tmdb base "https://api.themoviedb.org/3", tvdb "https://api4.thetvdb.com/v4", ... */ }
#[tokio::test] async fn retries_match_req_defaults() { /* stub answers 503 then 200: one retry for GET as Req's :transient; POST not retried */ }
```

- [ ] **Step 2:** Run: FAIL. **Step 3:** Implement. Install the ring provider once, as `mydia-net` does.
- [ ] **Step 4:** Run: PASS. Commit `feat(relay): upstream clients and test harness`.

### Task 7: HTTP skeleton, ops routes and jobs

**Files:**
- Create: `crates/relay/src/ops/{mod.rs,client_ip.rs,trusted_proxy.rs,rate_limit.rs,metrics.rs,middleware.rs,routes.rs}`, `crates/relay/src/{jobs.rs,client_config.rs}`
- Modify: `crates/relay/src/{lib.rs,main.rs}`
- Test: `crates/relay/tests/ops.rs`

**Interfaces:**
- Produces:
  - `build_app(state: AppState) -> Router`: the middleware stack of spec §5.2 (items 1–6; item 7 comes in Task 9), with the catch-all 404 `Not found`.
  - `ClientIp(pub IpAddr)` extractor.
  - `RateLimiter::check(&self, id: &str, limit: u32, window: Duration) -> Result<(), RetryAfter>`.
  - `Metrics::inc(&self, name: &'static str, labels: &[(&'static str, &str)])` and `Metrics::render(&self) -> String`.
  - `jobs::Jobs::spawn_periodic(&mut self, name: &'static str, every: Duration, f: impl Fn() -> BoxFuture<'static, ()>)` and `Jobs::shutdown(self)`.
  - `pub fn mark_public(resp: &mut Response)`.

- [ ] **Step 1:** Port `client_ip_test.exs`, `trusted_proxy_test.exs`, `private_by_default_test.exs`, `ip_route_test.exs`, `client_config_test.exs` and the `/health`, `/stats` and `/metrics` cases. List `atom_exhaustion_test.exs` in `skipped-tests.txt`, because Rust has no atom table. Add:

```rust
#[tokio::test] async fn unknown_route_is_plain_404() { /* GET /nope → 404, body "Not found", cache-control "private, no-store" */ }
#[tokio::test] async fn cors_preflight_matches_corsica() { /* OPTIONS with Origin + Access-Control-Request-Method → Corsica's status and headers (copy from a Corsica 2.1 run; record expected in the test) */ }
#[tokio::test] async fn head_has_no_body() {}
#[tokio::test] async fn request_id_is_echoed_or_generated() {}
#[tokio::test] async fn metrics_text_order() { /* inc two counters with labels out of order → lines sorted as MetadataRelay.Metrics.render */ }
#[tokio::test] async fn shutdown_cancels_jobs_and_drains() { /* a job sleeping 10s; Jobs::shutdown returns within 1s; an in-flight slow request completes */ }
```

- [ ] **Step 2:** Run: FAIL. **Step 3:** Implement from `Router` (health, stats, metrics, client-config, ip), `ClientIp`, `TrustedProxy`, `RateLimiter`, `Metrics`, `ClientConfig` and `PrivateByDefault`. `main.rs` serves with `with_graceful_shutdown` (SIGTERM or SIGINT, 30 s drain), logs the boot lines of `Application.start`, and calls `Jobs::shutdown`.
- [ ] **Step 4:** Run: PASS. Commit `feat(relay): HTTP skeleton, ops routes and jobs`.

### Task 8: PARITY ledger wiring

**Files:** Create `crates/relay/PARITY.toml`. Modify `parity/src/ledger.rs` and `parity/src/check.rs`. Test: `parity/tests/relay_ledger.rs`.

Ledgers today are keyed to mydia's `inventory.json` and `slices.toml`. The relay is not in that inventory, so it gets its own owner, `relay`. `ledger.rs` loads `crates/relay/PARITY.toml`, which `parity sync` never touches. `check` validates it against `parity/relay/routes.txt` and `parity/relay/COMMIT` (the ledger's `tracked_commit` must equal the file).

- [ ] **Step 1: Tests**: `relay_ledger_must_cover_every_route` (a `routes.txt` line with no entry → check fails, naming it); `relay_ledger_commit_must_match_pin`; `relay_verified_entries_need_passing_evidence` (same JUnit rule as slices).
- [ ] **Step 2:** FAIL. **Step 3:** Implement. Write `PARITY.toml` with one entry per `routes.txt` line plus one per job (`player_logs_sweeper`, `backup_sweeper`, `report_budget_reset`, `releases_poller`, `tvdb_token_refresh`), all `status = "todo"`. Tasks 9–24 set them to `verified` with their evidence tests.
- [ ] **Step 4:** Run the tests and `cargo run -p mydia-parity -- check`: PASS. Commit `chore(relay): parity ledger`.

### Task 9: Response cache layer and proxy rate limit

**Files:** Create `crates/relay/src/cache/layer.rs`, `crates/relay/src/proxy/{mod.rs,proxy_rate_limit.rs}`. Test: `crates/relay/tests/cache_layer.rs`.

**Interfaces:**
- Produces: `cache::layer::CacheLayer` (tower layer) and `proxy::ProxyRateLimitLayer`, added to `build_app` in that order (§5.2 item 7); `proxy::router() -> Router<AppState>` (empty here, filled by Tasks 10–12).

- [ ] **Step 1:** Port `plug/cache_test.exs` and `plug/proxy_rate_limit_test.exs`. Add:

```rust
#[tokio::test] async fn hit_is_public_and_identical() { /* second GET: same status, headers, body bytes; upstream stub saw 1 request; cache-control public as Plug.Cache sets */ }
#[tokio::test] async fn non_2xx_and_errors_are_not_cached() { /* stub 500, then 200 HTML interstitial routed through a handler that errors → 2 upstream calls on repeat */ }
#[tokio::test] async fn only_subtitle_search_post_is_cached() { /* POST /api/v1/subtitles/search cached by body hash; POST /feedback never cached; POST /api/v1/subtitles/search/ (trailing slash) not cached */ }
#[tokio::test] async fn hit_skips_rate_limit() {}
```

- [ ] **Step 2:** Run: FAIL. **Step 3:** Implement from `Plug.Cache`: which methods and paths are cacheable, the canonical-body key, which headers are stored, and when the TTL comes from `Settling` vs `auto_ttl`. Then `Plug.ProxyRateLimit`.
- [ ] **Step 4:** Run: PASS. Update PARITY. Commit `feat(relay): response cache layer and proxy rate limit`.

### Task 10: TMDB proxy

**Files:** Create `crates/relay/src/proxy/tmdb.rs`. Test: `crates/relay/tests/tmdb.rs`.

**Interfaces:** `proxy::tmdb::routes() -> Router<AppState>` with every `/tmdb/**` and `/configuration` route in `routes.txt`.

- [ ] **Step 1:** Port `tmdb/handler_test.exs`. Add one test per route, checking the upstream path, query (`api_key` placement, passthrough parameters) and the answer's status and body bytes, plus the router's error mapping (missing key → Elixir's status and body; upstream 404 / 429 / timeout).
- [ ] **Step 2:** Run: FAIL. **Step 3:** Implement from `TMDB.Client`, `TMDB.Handler` and `Router.handle_tmdb_request`, including the `/tmdb/watch/providers/:type` validation and the metrics labels.
- [ ] **Step 4:** Run: PASS. PARITY. Commit `feat(relay): TMDB proxy`.

### Task 11: TVDB proxy and token auth

**Files:** Create `crates/relay/src/proxy/{tvdb.rs,tvdb_auth.rs}`. Test: `crates/relay/tests/tvdb.rs`.

**Interfaces:** `TvdbAuth::token(&self) -> Result<String, TvdbError>` (cached, refreshes per `TVDB.Auth`), plus the job `tvdb_token_refresh` registered only when the key is set and not `test_key`; `proxy::tvdb::routes()`.

- [ ] **Step 1:** Port `tvdb/auth_test.exs`, `tvdb/client_test.exs` and `tvdb/handler_test.exs` (stub `/login` and the endpoints). **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS. PARITY. Commit `feat(relay): TVDB proxy and auth`.

### Task 12: Music and OpenLibrary proxies

**Files:** Create `crates/relay/src/proxy/{music.rs,openlibrary.rs}`. Test: `crates/relay/tests/music_openlibrary.rs`.

There are no ExUnit tests for these modules. The tests below are written from `Music.Client`/`Handler` and `OpenLibrary.Client`/`Handler`; list them in `PARITY.toml` as evidence.

- [ ] **Step 1: Tests**: one per route in `routes.txt` under `/music` and `/openlibrary`, asserting the upstream URL each Elixir function builds (path, `fmt=json`, `inc=` lists, limits), the User-Agent MusicBrainz requires, the `/music/cover/:id` redirect or body behaviour, and the error mapping in `Router.handle_music_request` / `handle_openlibrary_request`.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS. PARITY. Commit `feat(relay): music and OpenLibrary proxies`.

### Task 13: Subtitles (SubDL)

**Files:** Create `crates/relay/src/subtitles/{mod.rs,client.rs,file_id.rs,archive.rs,handler.rs}`. Test: `crates/relay/tests/subtitles.rs`.

**Interfaces:** `file_id::{encode, decode}` per `SubDL.FileId`; `archive::unwrap(zip: &[u8]) -> Result<(String, Vec<u8>), ArchiveError>` per `Subtitles.Archive`; `subtitles::routes()`.

- [ ] **Step 1:** Port `subdl/client_test.exs`, `subdl/configuration_test.exs`, `subdl/file_id_test.exs`, `subdl/handler_test.exs`, `subdl/router_test.exs` and `subtitles/archive_test.exs`. Add:

```rust
#[tokio::test] async fn subdl_anomaly_is_error_not_empty() { /* stub returns HTML 200 → 502 and a repeat calls upstream again */ }
#[tokio::test] async fn download_never_sends_key_to_dl_host() { /* stub dl request headers/query contain no SUBDL_API_KEY */ }
#[tokio::test] async fn health_reports_subtitles_configured() {}
```

- [ ] **Step 2:** FAIL. **Step 3:** Implement. Archive extraction applies the same entry and size limits as Elixir and never writes to disk. **Step 4:** PASS. PARITY. Commit `feat(relay): SubDL subtitles`.

### Task 14: Pairing

**Files:** Create `crates/relay/src/pairing/{mod.rs,handler.rs}`. Test: `crates/relay/tests/pairing.rs`.

**Interfaces:** `Pairing { redis: Option<RedisHandle>, memory: MemoryClaims, clock }` with `create_claim`, `fetch_claim`, `delete_claim`, and the v2 sealed variants per `Pairing` (lookup keys sealed with `rendezvous_master_pepper`); `pairing::routes()` (sets `access-control-allow-origin: *` per route).

- [ ] **Step 1:** Port `pairing_test.exs`, `pairing/handler_test.exs` and `pairing_cors_test.exs`. Add:

```rust
#[tokio::test] async fn redis_value_is_raw_node_addr() { /* GET pairing:<CODE> == request node_addr bytes; TTL ≤ 300 */ }
#[tokio::test] async fn pairing_survives_redis_outage() { /* closed-port Redis: create + fetch via memory works */ }
#[tokio::test] async fn claim_rate_limited_per_ip() {}
```

- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS. PARITY. Commit `feat(relay): pairing claims`.

### Task 15: Player log ingestion

**Files:** Create `crates/relay/src/player_logs/{mod.rs,ingest.rs,store.rs,report_budget.rs,handler.rs}`, `crates/relay/src/ingest_rejection.rs`. Test: `crates/relay/tests/player_logs_ingest.rs`.

**Interfaces:** `Store::{write_stream, write_report, stream_lines, delete}` with paths as in spec §4.2; `ReportBudget::charge(&self, ip: IpAddr, bytes: u64, today: NaiveDate) -> Result<(), BudgetExceeded>`, plus the job `report_budget_reset`; `IngestRejection` per its module; `player_logs::routes()` for `POST /player-logs`.

- [ ] **Step 1:** Port `player_logs/handler_test.exs`, `player_logs/ingest_test.exs`, `player_logs/player_logs_test.exs` and `ingest_rejection_test.exs`. Add:

```rust
#[tokio::test] async fn gzip_bomb_is_rejected_within_limit() { /* 1 KB gzip inflating to 1 GB → Elixir's rejection status; peak decoded bytes bounded by the Elixir limit */ }
#[tokio::test] async fn files_land_where_elixir_puts_them() { /* stream/<device>/<date>/<first_t>-<rand>.ndjson.gz, gunzip == lines */ }
```

- [ ] **Step 2:** FAIL. **Step 3:** Implement. Gunzip into a bounded buffer; write `.tmp` then rename. **Step 4:** PASS. PARITY. Commit `feat(relay): player log ingestion`.

### Task 16: Player log query and sweeper

**Files:** Create `crates/relay/src/player_logs/{query.rs,sweeper.rs}`. Test: `crates/relay/tests/player_logs_query.rs`.

**Interfaces:** `Query::parse(params: &HashMap<String,String>, now_ms: i64) -> Result<Query, QueryError>` and `query::source(db, &Query) -> Result<(String, Vec<ChunkRef>), QueryError>`, used by Task 22; the job `player_logs_sweeper` (hourly).

- [ ] **Step 1:** Port `player_logs/query_test.exs` and `player_logs/sweep_test.exs` (file mtimes set with `filetime`). **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS. PARITY. Commit `feat(relay): player log query and sweeper`.

### Task 17: Backup rules and store

**Files:** Create `crates/relay/src/backup/{mod.rs,auth.rs,store.rs,rules.rs}`. Test: `crates/relay/tests/backup_rules.rs`.

**Interfaces:**
- `auth::verify(header: &str, method: &str, path: &str, body: &[u8], now_ms: i64) -> Result<Signer, AuthError>` per `Backup.Auth`.
- `store::slot_path(vault: &str, slot: &str, seq: i64, gen: &str) -> Result<PathBuf, StoreError>`, `store::new_gen() -> String`, `store::write`, `store::read`.
- `rules`: one async fn per `MetadataRelay.Backup` public function (`create_vault`, `lookup`, `get_vault`, `delete_vault`, `put_slot`, `get_slot`, `add_member`, ...), each returning `Result<_, BackupError>`, where `BackupError` carries Elixir's error code strings.

- [ ] **Step 1:** Port `backup/auth_test.exs`, `backup/backup_test.exs`, `backup/members_test.exs` and `backup/store_test.exs`. Add `write_is_tmp_then_rename` (no final-name file exists while the write is still in progress).
- [ ] **Step 2:** FAIL. **Step 3:** Implement. Vault creation's checks run in one `Db::write_txn`. **Step 4:** PASS. Commit `feat(relay): backup rules and store`.

### Task 18: Backup HTTP API and sweeper

**Files:** Create `crates/relay/src/backup/{handler.rs,sweeper.rs}`. Test: `crates/relay/tests/backup_api.rs`.

**Interfaces:** `backup::routes()` nested at `/backup/v1`, with the signed path being the full request path; the job `backup_sweeper` (hourly, 180-day idle).

- [ ] **Step 1:** Port `backup/handler_test.exs`, `backup/backup_concurrency_test.exs` and `backup/sweep_test.exs`. Add `slot_over_limit_is_413_without_reading_all` (a 5 MiB body answers Elixir's status for slots over 4,194,304 bytes, and the server reads at most the limit plus one chunk) and `json_content_type_is_refused` (`application/json` gets Elixir's answer).
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS. PARITY. Commit `feat(relay): backup API and sweeper`.

### Task 19: Feedback

**Files:** Create `crates/relay/src/feedback/{mod.rs,notifier.rs}`. Test: `crates/relay/tests/feedback.rs`.

**Interfaces:** `feedback::submit(state, input, ip) -> Result<Model, FeedbackError>`; `Notifier` trait with `SmtpNotifier` (lettre, TLS as runtime.exs, 2 retries) and a `RecordingNotifier` for tests; `feedback::set_state(db, id, State)` and `set_github_ref(db, id, Option<String>)`, used by Task 23.

- [ ] **Step 1:** Port `feedback_test.exs` and `feedback_ingest_test.exs`. Add `mail_failure_does_not_fail_request` and `email_subject_and_body_match_notifier` (exact strings from `Feedback.Notifier`).
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS. PARITY. Commit `feat(relay): feedback`.

### Task 20: Crash reports into ErrorTracker

**Files:** Create `crates/relay/src/crashes.rs`. Test: `crates/relay/tests/crashes.rs`.

**Interfaces:** `crashes::report(db, input: CrashReport, now) -> Result<(), CrashError>`; `crashes::{resolve, unresolve, mute, unmute}(db, error_id)`, used by Task 24.

- [ ] **Step 1:** Port `crash_report_test.exs`. Add `rows_match_error_tracker` (the fixture report from Task 2, posted to Rust, gives the same `error_tracker_errors` fingerprint, kind, reason, source and status, and an occurrence with equal `context`, `breadcrumbs` and `stacktrace` JSON, ignoring ids and times) and `repeat_report_upserts_one_error`.
- [ ] **Step 2:** FAIL. **Step 3:** Implement from `Router.handle_crash_report` and error_tracker 0.9.0's `ErrorTracker.report/3`, `Error.new`, `Occurrence` and `Stacktrace`. Read the hex package source at that version for the fingerprint.
- [ ] **Step 4:** PASS. PARITY. Commit `feat(relay): crash reports in ErrorTracker tables`.

### Task 21: Update check and releases poller

**Files:** Create `crates/relay/src/update_check/{mod.rs,releases.rs}`. Test: `crates/relay/tests/update_check.rs`.

**Interfaces:** `Releases::latest(&self) -> Option<Release>`, plus the job `releases_poller` (hourly, GitHub `/repos/getmydia/mydia/releases`); `update_check::record(db, input, now)`.

- [ ] **Step 1:** Port `update_check_test.exs`. **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS. PARITY. Commit `feat(relay): update check`.

### Task 22: Dashboard foundation and /logs/raw

**Files:** Create `crates/relay/src/dashboard/{mod.rs,auth.rs,csrf.rs,assets.rs,logs_raw.rs}`, `crates/relay/assets/app.css` (copied from the pin's `priv/static/assets/css/app.css`), `crates/relay/templates/layout.html` (from `root.html.heex`), `scripts/relay-css.sh`. Test: `crates/relay/tests/dashboard.rs`.

**Interfaces:** `dashboard::routes() -> Router<AppState>`, layered with `BasicAuth` (realm `Metadata Relay Dashboard`, `subtle` comparison) and `CsrfGuard` (POST only: `Sec-Fetch-Site: same-origin`, or `Origin`/`Referer` matching the request origin; otherwise 403).

- [ ] **Step 1:** Port `dashboard_auth_test.exs` and `logs_raw_controller_test.exs`. Add `cross_site_post_is_403`, `same_origin_post_passes`, and `logs_raw_streams_in_batches` (a 2,000-line stored chunk arrives as a chunked response; the handler never holds more than one file).
- [ ] **Step 2:** FAIL. **Step 3:** Implement. `scripts/relay-css.sh` runs `pnpm dlx @tailwindcss/cli` over `crates/relay/templates` and writes `assets/app.css`. **Step 4:** PASS. PARITY. Commit `feat(relay): dashboard auth and /logs/raw`.

### Task 23: Feedback, installs and logs pages

**Files:** Create `crates/relay/src/dashboard/{feedback.rs,installs.rs,logs.rs}` and templates `feedback.html`, `installs.html`, `logs.html`, `device.html`, ported class for class from the `.heex` files. Test: extend `crates/relay/tests/dashboard.rs`.

- [ ] **Step 1:** Port `feedback_live_test.exs`, `installs_live_test.exs` and `logs_live_test.exs`, turning event-driven tests into GET and POST-redirect tests. For example, `mark_read` becomes `POST /feedback/:id/read` → 303 to `/feedback?<filters>`, after which the row's state is `read`. Check the content with substring and selector asserts (the `scraper` dev-dependency).
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS. PARITY. Commit `feat(relay): feedback, installs and logs pages`.

### Task 24: /errors dashboard

**Files:** Create `crates/relay/src/dashboard/errors.rs` and templates `errors.html`, `error.html` (markup ported from error_tracker 0.9.0's web components). Test: `crates/relay/tests/errors_dashboard.rs`.

- [ ] **Step 1: Tests**: the list shows unresolved errors by default; the status filter, search on reason/source and pagination (page size from ErrorTracker) work; the detail page shows occurrences, stacktrace lines, context and breadcrumbs; resolve, unresolve, mute and unmute POSTs change the row as ErrorTracker does and redirect back; on the Task 2 `elixir.db`, the page lists the fixture error.
- [ ] **Step 2:** FAIL. **Step 3:** Implement using `crashes::{resolve, ...}`. **Step 4:** PASS. PARITY. Commit `feat(relay): errors dashboard`.

### Task 25: Differential replay tooling

**Files:**
- Create: `parity/relay/replay.patch` (adds `RELAY_UPSTREAM_*` overrides to the pinned `tmdb/client.ex`, `tvdb/client.ex`, `tvdb/auth.ex`, `music/client.ex`, `open_library/client.ex`, `subdl/client.ex` and `update_check/releases.ex`, reading `System.get_env` with the current URL as the default)
- Modify `parity/src/replay.rs`: `Request` gains `raw_body_file: Option<String>` (bytes sent as is), `content_type: Option<String>`, `sign: Option<String>` (the name of an Ed25519 key in `parity/relay/keys/`; the replay computes `MydiaSig` at send time, for each side), and `basic_auth: bool` (uses `--basic-auth user:pass`).
- Create `parity/src/relay_state.rs` and the subcommands `parity relay-upstream --dir parity/relay/upstream --port N` (fake upstream serving `<method>/<path>?<query>.{status,headers,body}` files, counting requests per `x-relay-side` header or per listening port: two ports, one per side) and `parity relay-state <left-dir> <right-dir> --upstream <url>` (compares every table's rows except ids and timestamps the spec allows, player_logs and backup file trees with random name parts normalised and gz contents compared, and upstream counts).
- Tests in `parity/tests/relay_replay.rs`.

- [ ] **Step 1: Tests**: `signed_request_verifies` (a request built with `sign` passes `mydia-relay`'s `backup::auth::verify`, reached through a dev-dependency); `raw_body_sent_verbatim`; `relay_state_reports_row_difference`; `relay_state_normalises_random_file_names`; `fake_upstream_counts_per_side`.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS. Commit `feat(parity): relay replay support`.

### Task 26: Replay script and request file, run to green

**Files:** Create `scripts/relay-replay.sh`, `parity/replay/relay.toml`, `parity/relay/upstream/**` (recorded bodies: record once with real keys via `scripts/relay-replay.sh --record`, which runs the patched Elixir relay against the real APIs through `parity relay-upstream --record`, then commit), `parity/relay/keys/*.key`.

- [ ] **Step 1:** `relay-replay.sh <mydia-repo>`:
  1. Builds `mydia-relay`.
  2. Makes a worktree at the pin, applies `replay.patch` (exits if `git apply --check` fails), and runs `mix deps.get`.
  3. Seeds a SQLite file by starting the Elixir relay once.
  4. Copies the file per side, and gives each side its own Redis database number (`REDIS_URL=redis://127.0.0.1:$((PORT+3))/1` and `/2`) and its own data dirs.
  5. Starts the fake upstream (two ports) and both relays, with identical env except `PORT`, the paths, and `REDIS_URL`.
  6. Runs `parity replay --requests parity/replay/relay.toml`, then `parity relay-state`.
  7. Stops everything and removes the worktree on exit.
- [ ] **Step 2:** Write `relay.toml` to cover spec §8.2's list. Every route in `routes.txt` appears at least once; each `ignore` carries a comment naming its deviation.
- [ ] **Step 3:** Run it. Each difference is either fixed in the owning module, with a test added to that module's test file, or documented as an `ignore` with its reason. Repeat until the run is clean.
- [ ] **Step 4:** Commit `test(relay): differential replay against the Elixir relay`.

### Task 27: Image, release workflow, CI and cutover runbook

**Files:** Create `Dockerfile.relay`, `.github/workflows/relay-release.yml`, `docs/relay/cutover.md`, `crates/relay/AGENTS.md`. Modify `AGENTS.md` (directory map: `crates/relay`; the Tests section: `MYDIA_TEST_REDIS_URL` and `MYDIA_REQUIRE_REDIS`), and the CI workflow (sets `MYDIA_REQUIRE_REDIS=1`).

- [ ] **Step 1:** `Dockerfile.relay`: a `cargo build --release -p mydia-relay --target x86_64-unknown-linux-musl` (and aarch64) stage, then a `gcr.io/distroless/static` image with `MYDIA_RELAY_ENV=prod`, `EXPOSE 4001`, and the same `SQLITE_DB_PATH`, user and working dir as the Elixir `Dockerfile`.
- [ ] **Step 2:** Run `docker build -f Dockerfile.relay .`, then `docker run` with dev env and `curl /health`: expect 200 with Elixir's JSON shape.
- [ ] **Step 3:** `relay-release.yml` on `relay-v*` tags: a multi-arch buildx push to `ghcr.io/getmydia/mydia/metadata-relay` with the semver tags and attestations of mydia's `deploy-relay.yml`.
- [ ] **Step 4:** `docs/relay/cutover.md` holds spec §9.2 as a checklist with the exact smoke-check `curl` commands, plus the rollback command.
- [ ] **Step 5:** Run `cargo run -p mydia-parity -- check --junit target/nextest/ci/junit.xml`: every relay entry is `verified`. Commit `build(relay): image, release workflow and cutover runbook`.

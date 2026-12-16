# mydia-relay: porting the metadata relay to Rust

- **Date:** 2026-12-16
- **Status:** Draft, awaiting review
- **Source of truth for behaviour:** `../mydia/metadata-relay` (Elixir, Plug, Phoenix), pinned commit `870a9ecb0cb0cb7f12e7ce36cb91b835d1080051` (2026-12-13), recorded in `parity/relay/COMMIT`

## 1. Goal

`mydia-relay` is a drop-in replacement for the Elixir metadata relay deployed at `relay.mydia.dev`. When it is done:

- every client (Elixir mydia, mydia-rs, the Flutter player on every platform) sees the same wire contract and notices nothing;
- it runs on the Elixir relay's volume and Redis unchanged: the same SQLite file, the same player log and backup files, the same Redis keys and values;
- rolling back is redeploying the Elixir image, with no data migration in either direction;
- the maintainer dashboards (`/errors`, `/feedback`, `/installs`, `/logs`, `/logs/raw`) work as server-rendered HTML.

It lives in the mydia-rs workspace as one binary crate and ships as the existing image `ghcr.io/getmydia/mydia/metadata-relay`.

### Non-goals

- No new relay features and no wire contract changes. A bug found in Elixir is ported as is and filed against Elixir, unless fixing it changes no client-visible behaviour.
- No live updates in the dashboards.
- No use of mydia-rs's `Feature`/slice machinery, `mydia-http`, `mydia-config` or settings: the relay has none of mydia's accounts, CSRF or settings model.

## 2. Scope: what the relay does

| Area | Elixir modules | Routes |
|---|---|---|
| Ops | `Router` (health, stats, metrics), `ClientIp`, `TrustedProxy`, `Metrics`, `RateLimiter`, `Plug.ProxyRateLimit`, `ClientConfig`, `IngestRejection` | `GET /health`, `/stats`, `/metrics`, `/client-config`, `/ip` |
| Metadata proxy | `TMDB.*`, `TVDB.*` (incl. `Auth` token refresh), `Music.*` (MusicBrainz, Cover Art Archive), `OpenLibrary.*`, `Plug.Cache`, `Cache.*` (in-memory, Redis, `Settling`) | `GET /configuration`, `/tmdb/**`, `/tvdb/**`, `/music/**`, `/openlibrary/**` |
| Subtitles | `SubDL.*`, `Subtitles.Archive` | `POST /api/v1/subtitles/search`, `GET /api/v1/subtitles/download-url/:id`, `GET /api/v1/subtitles/download/:id` |
| Pairing | `Pairing`, `Pairing.Handler`, `PairingStore` | `POST/GET/DELETE /pairing/claim[/:code]`, `POST/GET/DELETE /pairing/v2/claim[/:lookup_key]` |
| Player logs | `PlayerLogs.*` (ingest, store, query, report budget, sweeper) | `POST /player-logs`, `GET /logs/raw` |
| Backup | `Backup.*` (auth, vault, member, slot, store, sweeper) | everything under `/backup/v1` (`docs/backup.md`) |
| Feedback | `Feedback`, `Feedback.Notifier`, `Mailer` | `POST /feedback` |
| Crash reports | `Router.handle_crash_report`, ErrorTracker | `POST /crashes/report` |
| Update check | `UpdateCheck.*` (incl. the GitHub releases poller) | `POST /update-check` |
| Dashboards | `MetadataRelayWeb.*`, ErrorTracker's web UI | `/errors`, `/feedback`, `/installs`, `/logs`, `/logs/devices/:device_id`, `/logs/raw` |

The route list in `parity/relay/routes.txt` (generated from the pinned commit's routers) is authoritative; `crates/relay/PARITY.toml` has one entry per route.

## 3. Crate layout and runtime

`crates/relay/` is the package `mydia-relay` with the binary `mydia-relay`, added to the workspace `members`. It depends on:

- `mydia-core` for `Clock` and `Classify`;
- `mydia-db` for the SQLite connection, the Elixir encodings (`binary_id`, `utc_datetime`, dates, arrays) and the baseline migration mechanism;
- axum, tower, reqwest (rustls, ring provider, as `mydia-net`), redis, askama, lettre, ed25519-dalek, flate2, zip, ipnet.

It does not depend on `mydia-net` (its `Client::new` takes mydia's `Config` and proxy rules), `mydia-http`, `mydia-config` or any feature crate.

```
crates/relay/src/
  main.rs            env config, tracing, serve, graceful shutdown
  config.rs          every env var of runtime.exs, same defaults and blank handling
  app.rs             axum Router: API routes plus dashboards
  ops/               health, stats, metrics, client_ip, trusted_proxy, rate_limit
  cache/             Adapter trait; in_memory (TTL + LRU), redis, etf, settling, ttl rules
  proxy/             tmdb, tvdb (+ auth), music, openlibrary, cache layer
  subtitles/         subdl client and handler, file_id codec, archive unwrapping
  pairing/           v1 and v2 claims (Redis, falling back to memory)
  player_logs/       ingest, store, query, report budget, sweeper
  backup/            /backup/v1 handlers, MydiaSig auth, vault/member/slot rules, store, sweeper
  feedback/          ingestion and SMTP notifier
  crashes/           POST /crashes/report into ErrorTracker's tables
  update_check/      ingestion and the GitHub releases poller
  client_config.rs, ingest_rejection.rs
  dashboard/         askama pages, /logs/raw, basic auth, form CSRF guard
```

Each module's error enum implements `mydia_core::error::Classify`. Time comes from `Clock` everywhere, so sweepers, budgets, TTLs and signature windows are testable.

### Runtime

- One tokio runtime. Each Elixir GenServer with periodic work becomes a task in a `JoinSet` cancelled on shutdown: the player log and backup sweepers (hourly), the releases poller (hourly), the TVDB token refresh (only when `TVDB_API_KEY` is set and not `test_key`, as `maybe_tvdb_auth`), and the report budget's daily reset.
- Boot logs match Elixir's: which cache backend was chosen, whether SubDL and TVDB are configured, and the client config.
- `SIGTERM` stops accepting connections, lets in-flight requests finish (30 s cap) and cancels the tasks.

### Configuration

Every variable keeps its Elixir name, default and parsing, including `MetadataRelay.Config.get_non_blank` (blank means unset) and the positive-integer fallbacks:

`PORT` (4001), `SQLITE_DB_PATH` (`./metadata_relay.db`), `REDIS_URL`, `DASHBOARD_USERNAME`, `DASHBOARD_PASSWORD`, `TMDB_API_KEY`, `TVDB_API_KEY`, `SUBDL_API_KEY`, `RENDEZVOUS_MASTER_PEPPER`, `CLIENT_CONFIG_RELAYS`, `RELAY_PROXY_RATE_LIMIT`, `RELAY_TRUSTED_PROXY_CIDRS`, `RELAY_BACKUP_ADDRESS_LIMITS`, `PLAYER_LOGS_DIR`, `PLAYER_LOGS_MAX_BYTES`, `PLAYER_LOGS_REPORT_BUDGET_BYTES`, `BACKUP_DIR`, `BACKUP_MAX_BYTES`, `BACKUP_MAX_VAULTS`, `FEEDBACK_EMAIL_TO`, `FEEDBACK_EMAIL_FROM`, `FEEDBACK_DASHBOARD_URL`, `SMTP_HOST`, `SMTP_PORT`, `SMTP_USERNAME`, `SMTP_PASSWORD`, `PHX_HOST` (the relay's own host, used by `relay_base_url` for subtitle download URLs).

The Mix environment becomes `MYDIA_RELAY_ENV` (`prod`, `dev`, `test`; default `dev`). With `prod`, as in `runtime.exs`: blank or missing dashboard credentials, a missing `RENDEZVOUS_MASTER_PEPPER`, or `FEEDBACK_EMAIL_TO` without `SMTP_HOST` stop the boot with Elixir's message. Outside `prod` the dashboard credentials default to `admin`/`admin`.

New, for testing and replay only: `RELAY_UPSTREAM_TMDB_URL`, `RELAY_UPSTREAM_TVDB_URL`, `RELAY_UPSTREAM_MUSICBRAINZ_URL`, `RELAY_UPSTREAM_COVERART_URL`, `RELAY_UPSTREAM_OPENLIBRARY_URL`, `RELAY_UPSTREAM_SUBDL_API_URL`, `RELAY_UPSTREAM_SUBDL_DL_URL`, `RELAY_UPSTREAM_GITHUB_URL`. Unset means the production URL. The replay patch (§8.2) gives Elixir the same variables.

### Elixir drift

The pinned commit is in `parity/relay/COMMIT`. Relay changes made in Elixir after it are ported from `git diff <pin>..<new> -- metadata-relay` and the pin is moved in the same commit. The Elixir relay is frozen from the start of the last drift port until cutover.

## 4. Storage compatibility

The rule: every byte the Elixir relay persists is read and written in Elixir's format.

### 4.1 SQLite

- One file at `SQLITE_DB_PATH`, WAL journal, a pool of 5 connections, as Ecto runs it.
- SeaORM entities, written by hand, for each live table: `feedback_submissions`, `player_log_devices`, `player_log_chunks`, `player_log_reports`, `update_checks`, the `backup_*` tables, and ErrorTracker's `error_tracker_meta`, `error_tracker_errors`, `error_tracker_occurrences`. Tables dropped by `20260122130135_drop_relay_tables` (`relay_instances`, `relay_claims`, `pairing_claims`) are not modelled.
- Column encodings follow ecto_sqlite3 through `mydia-db`: `binary_id` as text UUIDs, `utc_datetime` as ISO 8601 text without fraction, `utc_datetime_usec` with microseconds, `date` as `YYYY-MM-DD`, maps as JSON text, booleans as integers. Each entity's encodings are pinned by a test that reads rows Elixir wrote (§8.1).
- **Baseline.** `mydia-relay` has its own `mydia-db` baseline: the pinned commit's schema as SQL, plus every Elixir migration version in `schema_migrations` and ErrorTracker's `error_tracker_meta` version (V05). An empty or missing file gets the baseline, so Elixir can open a Rust-created database without migrating.
- **Existing files.** A file whose `schema_migrations` holds exactly the baseline's versions is used as is. Missing versions (an older Elixir) or unknown versions (a newer Elixir) stop the boot, naming them.

### 4.2 Files

- Player logs under `PLAYER_LOGS_DIR` (default `player_logs/` beside the database): `stream/<device_id>/<YYYY-MM-DD>/<first_t>-<rand>.ndjson.gz` and `reports/<code>/<first_t>-<rand>.ndjson.gz`, gzip, written to `<name>.tmp` then renamed.
- Backup slots under `BACKUP_DIR` (default `backup/` beside the database): `<vault_id>/<slot_id>-<seq>-<gen>.bin`, ids and generations validated as lowercase hex before they become path segments, `.tmp` then rename.
- The sweepers apply Elixir's rules to the same globs: retention by mtime, the `PLAYER_LOGS_MAX_BYTES` and `BACKUP_MAX_BYTES` caps, stale `.tmp` cleanup, and the 180-day vault idle expiry.

### 4.3 Redis

`REDIS_URL` is parsed as `Application.parse_redis_url`: `redis://` or `rediss://`, host defaulting to `localhost`, port to 6379, and the password from the userinfo (`:pw@` or `user:pw@`). An unparsable URL logs a warning and falls back to memory.

- **Response cache.** The key is `metadata_relay:` + `Cache.build_key` (`<METHOD>:<path>:<query_string>`), or for `POST /api/v1/subtitles/search` the path plus the sha256 of the canonicalised body, as `Plug.Cache` builds it. The value is `:erlang.term_to_binary(%{status: integer, headers: [{binary, binary}], body: binary, ttl_ms: integer, stored_at_ms: integer})` (as `Plug.Cache` builds it), stored with `SETEX` and the TTL from `Cache.auto_ttl` (and `Settling`).
- `cache/etf.rs` is a small codec for exactly that term: external format version 131, `MAP_EXT` with `ATOM_UTF8_EXT`/`SMALL_ATOM_UTF8_EXT` keys, `SMALL_INTEGER_EXT`/`INTEGER_EXT`/`SMALL_BIG_EXT`, `BINARY_EXT`, `LIST_EXT`/`NIL_EXT` and `SMALL_TUPLE_EXT`. Decoding anything else is a cache miss, as `binary_to_term(.., [:safe])` failing is in Elixir. Encoding emits what `term_to_binary/1` emits for that term (map keys in Erlang term order), pinned by tests against Elixir-generated bytes.
- **Pairing.** `SETEX pairing:<CODE>` and `pairing:v2:<lookup_key>` hold the raw value strings, TTL 300 s unless the request sets one, as `Pairing`.
- **Without Redis**, or when it fails at runtime, the cache uses the in-memory adapter (TTL plus LRU size limit as `Cache.InMemory`) and pairing uses an in-memory map with expiry, as the ETS fallback.

### 4.4 In-memory state

Rate-limit buckets, the report budget, the TVDB token, metrics counters and the cached latest release start empty on boot, as in Elixir.

## 5. HTTP surface

### 5.1 Contract

Paths, methods, status codes, headers and bodies match the pinned Elixir relay, including:

- the plain-text `404 Not found` catch-all (the backup API's 404 always has a JSON `error`, as `docs/backup.md` requires);
- `{"error": ..., "message": ...}` JSON error bodies, `retry-after` on 429, `{"error": "<code>"}` in `/backup/v1`;
- upstream bodies relayed as raw bytes, never decoded and re-encoded, so key order and number formatting are the upstream's, and cached bodies are what the client got;
- the `content-disposition` and `content-type` of subtitle downloads, the chunked `text/plain` of `/logs/raw`.

### 5.2 Middleware

In this order, mirroring `MetadataRelayWeb.Endpoint` and `MetadataRelay.Router`:

1. Static assets (`/assets/**`, `favicon.ico`, `robots.txt`), embedded in the binary.
2. `PrivateByDefault`: a response leaves with `cache-control: private, no-store` unless a handler marked it `public` (the cache layer and `/client-config`).
3. Request id: `x-request-id` taken from the request when valid, else generated, and set on the response.
4. `HEAD` served as `GET` without the body.
5. CORS as Corsica is configured: any origin, headers `content-type`, `authorization`, `x-request-id`, methods `GET POST PUT DELETE OPTIONS`, with Corsica's preflight answer. The pairing routes still set `access-control-allow-origin: *` themselves.
6. Body handling by content type: JSON and urlencoded parsed for the routes that take them; `application/x-ndjson`, `application/octet-stream` and `application/vnd.mydia.backup` passed raw (player logs gunzip their own body; backup signatures cover the exact bytes). Body size limits are Elixir's.
7. Response cache, then the proxy rate limit (only with `RELAY_PROXY_RATE_LIMIT`). A cache hit never reaches the limiter.

### 5.3 Caller identity

`ClientIp` is the socket peer, replaced by the furthest untrusted `X-Forwarded-For` hop only when the peer is inside `RELAY_TRUSTED_PROXY_CIDRS` (default loopback plus RFC 1918; setting it replaces the default). It keys rate limits, the report budget, backup address limits and `source_ip` columns. `GET /ip` reads `CF-Connecting-IP` from any peer, as documented in the relay's `CLAUDE.md`.

### 5.4 Upstreams

One reqwest client per upstream (TMDB, TVDB, MusicBrainz, Cover Art Archive, OpenLibrary, SubDL API, SubDL downloads, GitHub releases), each with the Elixir client's timeouts, retries, `User-Agent`, and API key placement (TMDB `api_key` query, TVDB bearer from `TVDB.Auth`, SubDL key on the API host only, never on `dl.subdl.com`). An upstream anomaly is an error, never an empty 200 (see `docs/gotchas.md`: the cache must not pin it).

### 5.5 Errors, logging, metrics

- Unexpected failures are logged with `tracing` and answered with Elixir's 5xx bodies. Request bodies are never logged.
- `/metrics` emits the same Prometheus text as `MetadataRelay.Metrics`: the same counter names, label keys, label sorting and line order.
- `/health` and `/stats` return Elixir's JSON, including `subtitles_configured`.

## 6. Feature notes

Behaviour follows the Elixir module named; these are the points most likely to be got wrong.

- **Cache TTLs** (`Cache.auto_ttl`): matched on key substrings exactly as Elixir does, including the coincidences `docs/gotchas.md` warns about, the ranked-list pattern, and the 1-hour TTL for genuine empty subtitle results. Only `status` 200–299 is cached. Exactly one POST is cacheable, by literal path equality.
- **Settling** (`Cache.Settling`): season and episode data still being filled in gets 6 hours instead of 14 days.
- **Backup** (`docs/backup.md`): `MydiaSig` Ed25519 over `METHOD\nPATH\nhex(sha256(body))\nts`, base64url without padding (padding tolerated), the timestamp window, the 4 MiB slot and 64 KiB JSON limits, 16 members, 600 writes per vault per hour, `507 relay_full` at `BACKUP_MAX_BYTES`/`BACKUP_MAX_VAULTS`, vault creation's checks in one transaction.
- **Player logs**: gzip NDJSON ingest, `kind: "report"` limited by the daily per-address `PLAYER_LOGS_REPORT_BUDGET_BYTES`, device upsert with `bytes_today`/`bytes_day`, `IngestRejection` reasons and status codes.
- **Crash reports**: written into ErrorTracker's tables the way `ErrorTracker.report/3` writes them: the fingerprint computed from the kind, reason and first stack frame by ErrorTracker's hashing, an upsert of `error_tracker_errors` following the pinned ErrorTracker version's rules for `status`, `muted` and `last_occurrence_at` and an `error_tracker_occurrences` insert with context, breadcrumbs and the stacktrace JSON. The router's own steps stay: rate limit, the reported error type as kind, and the module position as `nil`.
- **Feedback**: insert, then email through lettre over SMTP with the `Notifier`'s subject and body, STARTTLS/TLS verified against system roots, 2 retries. A mail failure never fails the request.
- **Update check**: weekly upsert per `install_id`, answer with the newest non-prerelease from the poller.
- **Pairing**: v1 codes upper-cased; v2 lookup keys are derived by clients; the relay only validates them as `Pairing` does. `RENDEZVOUS_MASTER_PEPPER` is required in prod at boot but unused at the pin.

## 7. Dashboards

- **Rendering.** askama templates compiled into the binary, ported class for class from the `.heex` files, so the pinned commit's compiled Tailwind CSS (`priv/static/assets/css/app.css`) applies unchanged. It is embedded; `app.js` (the LiveView client) is not shipped. `scripts/relay-css.sh` rebuilds the CSS with the Tailwind CLI when markup gains classes it lacks.
- **Auth.** HTTP basic auth, realm `Metadata Relay Dashboard`, credentials compared in constant time, on every dashboard route including `/logs/raw`.
- **CSRF.** Dashboard POSTs require `Sec-Fetch-Site: same-origin`, or an `Origin` (else `Referer`) matching the request's own origin; otherwise 403. This replaces `protect_from_forgery`.
- **Pages.**

| Route | Content | Actions |
|---|---|---|
| `/feedback` | Submissions; state and type filters as query parameters; expandable rows (`<details>`) | `POST /feedback/:id/read`, `/feedback/:id/archive`, `/feedback/:id/github-ref`, each redirecting back with the filters kept |
| `/installs` | Weekly update-check counts by version, architecture and database | none |
| `/logs` | Devices and reports | none |
| `/logs/devices/:device_id` | A device's sessions and chunks | none |
| `/logs/raw` | Plain text, chunked one stored file at a time in 500-line batches, `PlayerLogs.Query.parse` parameters | none |
| `/errors` | ErrorTracker's views: error list with status filter, search and pagination; error detail with occurrences, stacktrace, context and breadcrumbs | resolve/unresolve, mute/unmute, written as ErrorTracker writes them |

- Not ported: the `/live` socket, the session cookie, `Plug.MethodOverride`. Nothing outside the LiveViews uses them.

## 8. Verification

### 8.1 Tests

- `cargo nextest run -p mydia-relay`. Every ExUnit test at the pinned commit is ported to a Rust test under `crates/relay/tests/`, named after the Elixir test (`<module>_<test name>` in snake case). A test that cannot apply (LiveView-only behaviour) is listed in `parity/relay/skipped-tests.txt` with the reason.
- Upstreams are an in-process axum stub serving the Elixir suite's fixtures (`test/support/*_helpers.ex` and inline Bypass bodies, copied to `crates/relay/tests/fixtures/`), reached through `RELAY_UPSTREAM_*`. The stub records requests, so tests can assert upstream call counts (cache hits, the SubDL key never reaching `dl.subdl.com`).
- SQLite tests use temporary files. A fixture database written by the pinned Elixir relay (`crates/relay/tests/fixtures/elixir.db`, one row per table, every column filled) pins the encodings both ways: Rust reads it, and rows Rust writes are compared with it.
- ETF tests decode `term_to_binary` output captured from Elixir (`tests/fixtures/etf/*.bin`) and require Rust's encoding of the same term to match it byte for byte.
- Redis tests run when `MYDIA_TEST_REDIS_URL` is set; `MYDIA_REQUIRE_REDIS=1` (CI and the dev shell) makes its absence a failure. The dev shell starts a per-worktree `redis-server` on `PORT + 3` next to its Postgres, and `scripts/dev-env` sets the URL.
- `crates/relay/PARITY.toml` has one entry per route and per background job, with evidence tests checked by `parity check`.

### 8.2 Differential replay

- `parity/relay/replay.patch` is the replay fork of the Elixir relay: it adds the `RELAY_UPSTREAM_*` overrides (unset: today's URLs) and nothing else. It is never upstreamed and is deleted after cutover.
- `scripts/relay-replay.sh <mydia-repo>` makes a throwaway `git worktree` of the mydia repo at `parity/relay/COMMIT`, applies the patch (failing loudly if it no longer applies), and starts:
  - the patched Elixir relay and `mydia-relay`, each with its own copy of a seeded SQLite file, its own player log and backup directories, and its own Redis database number on one `redis-server`;
  - one fake upstream serving recorded responses (`parity/relay/upstream/`) and counting requests per relay.
- `parity replay --requests parity/replay/relay.toml` sends every request to both and compares status, body and the headers that matter (`cache-control`, `content-type`, `content-disposition`, `retry-after`, CORS headers). After the run it compares the upstream request counts per route, the rows of every table, and the file trees (names normalised for their random parts, contents compared after gunzip).
- `relay.toml` covers every route: cache misses then hits, the cacheable POST, every error branch reachable with the fake upstream, a full backup flow (vault creation, member add, slot put and get, delete) signed with real Ed25519 keys, gzipped player log uploads including a report over budget, pairing v1 and v2 round trips, and the dashboards' POST actions. Each `ignore` names the deviation it covers; dashboard HTML is excluded from body comparison and covered by tests instead.

## 9. Release and cutover

### 9.1 Build and release

- `Dockerfile.relay`: a static musl build of `mydia-relay` on a distroless base, `MYDIA_RELAY_ENV=prod`, the same port, user and volume paths as the Elixir image.
- `.github/workflows/relay-release.yml` on `relay-v*` tags: amd64 and arm64 images pushed to `ghcr.io/getmydia/mydia/metadata-relay` with semver tags and build attestations, as `deploy-relay.yml`. Keel and the Kubernetes manifests in `mydia/infra` stay unchanged. Versions start at `1.0.0`, above the Elixir line (`0.25.x`).
- CI: the relay joins the workspace nextest, clippy and fmt jobs, with Redis provided by the dev shell.

### 9.2 Cutover

1. Port any drift to the current Elixir relay and move the pin; freeze the Elixir relay.
2. Replay passes with no unexplained difference; `parity check` passes for `crates/relay`.
3. Snapshot the relay PVC (SQLite file with its WAL, `player_logs/`, `backup/`).
4. Tag `relay-v1.0.0`; Keel deploys it with the existing environment plus `MYDIA_RELAY_ENV=prod`.
5. Smoke check against production: `/health`, a TMDB route (cached and uncached), `/client-config`, a pairing v2 round trip, a backup vault lookup, and each dashboard page.
6. Rollback: retag the last Elixir image as `latest` (or pin it in the deployment). Storage is byte-compatible, so the Elixir relay resumes on the same volume and Redis.

After a stable week: delete `parity/relay/replay.patch` and `scripts/relay-replay.sh`, mark `mydia/metadata-relay` deprecated in favour of mydia-rs, and stop its CI and release workflows.

## 10. Open risks

- **ErrorTracker internals.** The fingerprint and the upsert are library internals, not a documented format. The pinned ErrorTracker version's code is the spec; tests compare against rows the Elixir relay wrote for the same reports.
- **ETF encoding detail.** A difference in how Rust encodes the cache map would only cost cache hits after a rollback, not correctness, because undecodable values are misses. The byte-for-byte tests keep it at zero.
- **Elixir drift.** The Elixir relay changes often (82 commits since September 2026). The pin, the diff-based drift port and the freeze before cutover bound it.

# Metadata Relay Service

A caching proxy service for TMDB and TVDB APIs built with Elixir, Plug, and Bandit.

## Overview

The Metadata Relay Service acts as an intermediary between the Mydia application and external metadata providers (TMDB and TVDB). It provides:

- **Caching**: Reduces API calls to external services and improves response times
- **Rate Limiting Protection**: Prevents hitting API rate limits
- **API Key Management**: Centralizes API key handling
- **High Performance**: Built on Bandit HTTP server for excellent throughput

## Technology Stack

- **Elixir**: Functional programming language with OTP supervision
- **Bandit**: Fast, lightweight HTTP/1.1 and HTTP/2 server
- **Plug**: Composable web middleware
- **Req**: Modern HTTP client
- **Cachex**: Powerful in-memory caching with TTL and LRU
- **Jason**: JSON encoding/decoding

## Local Development

### Prerequisites

- Elixir 1.17 or later
- Erlang/OTP 25 or later
- Docker and Docker Compose (alternative to local Elixir install)

### Using Docker (Recommended)

The Docker Compose configuration includes an optional Redis service for persistent caching. By default, Redis is enabled.

**With Redis (default):**

1. **Start all services**:

   ```bash
   HOST_UID=$(id -u) HOST_GID=$(id -g) docker-compose up -d --build
   ```

   This starts both the relay service and Redis, with the relay container user
   matching the current host user. A one-shot
   initialization service updates existing build, dependency, and database
   volume ownership without removing their contents.

2. **View logs**:

   ```bash
   docker-compose logs -f relay
   ```

3. **Stop all services**:
   ```bash
   docker-compose down
   ```

**Without Redis (in-memory cache only):**

To use in-memory caching instead of Redis:

1. **Edit docker-compose.yml** and comment out:

   - The `REDIS_URL` environment variable in the relay service
   - The entire `redis` service
   - The `depends_on: redis` line
   - The `redis_data` volume

2. **Start the service**:
   ```bash
   docker-compose up -d
   ```

**Accessing Redis directly:**

Redis is exposed on port 6379. You can connect using `redis-cli`:

```bash
docker-compose exec redis redis-cli

# View cache keys
KEYS metadata_relay:*

# View cache stats
INFO stats
```

### Using Local Elixir

1. **Install dependencies**:

   ```bash
   mix deps.get
   ```

2. **Run the server**:

   ```bash
   mix run --no-halt
   ```

3. **Run with iex (interactive shell)**:
   ```bash
   iex -S mix
   ```

### Testing

Run the test suite:

```bash
mix test
```

Run tests with coverage:

```bash
mix test --cover
```

### Code Formatting

Format code according to project standards:

```bash
mix format
```

## Configuration

The service is configured entirely via environment variables for maximum flexibility and security.

### Environment Variables

| Variable          | Required | Default            | Description                                                                                                             |
| ----------------- | -------- | ------------------ | ----------------------------------------------------------------------------------------------------------------------- |
| `PORT`            | No       | `4001`             | HTTP port the server listens on                                                                                         |
| `SQLITE_DB_PATH`  | No       | `./metadata_relay.db` | Path to the SQLite database file (`metadata-relay/docker-compose.yml` sets `/app/data/metadata_relay.db` directly, so update Compose if overriding it in Docker) |
| `DASHBOARD_USERNAME` | Yes (prod) | `admin` (dev/test) | Basic Auth username for the `/errors`, `/feedback`, `/logs`, and `/installs` dashboards. Blank values are rejected in production |
| `DASHBOARD_PASSWORD` | Yes (prod) | `admin` (dev/test) | Basic Auth password for the `/errors`, `/feedback`, `/logs`, and `/installs` dashboards. Blank values are rejected in production |
| `RENDEZVOUS_MASTER_PEPPER` | Yes (prod) | -         | Master pepper secret required at boot in production                                                                     |
| `TMDB_API_KEY`    | Yes      | -                  | API key for The Movie Database. Get one at https://www.themoviedb.org/settings/api                                      |
| `TVDB_API_KEY`    | Yes      | -                  | API key for TheTVDB. Get one at https://thetvdb.com/api-information                                                     |
| `SUBDL_API_KEY`   | No       | -                  | API key for SubDL subtitle support. Get one at https://subdl.com/panel/api                                              |
| `REDIS_URL`       | No       | -                  | Redis connection URL for persistent caching. Format: `redis://[password@]host:port`. If not set, uses in-memory caching |
| `FEEDBACK_EMAIL_TO` | No     | -                  | Email address that receives a notification for each new feedback submission. Notifications are disabled when unset       |
| `FEEDBACK_EMAIL_FROM` | No   | `metadata-relay@localhost` | Sender address for feedback notification emails                                                                   |
| `FEEDBACK_DASHBOARD_URL` | No | -                 | Public dashboard base URL included in feedback notification emails, for example `https://relay.example.com`             |
| `SMTP_HOST`       | Required when `FEEDBACK_EMAIL_TO` is set in production | - | SMTP relay host used to send feedback notification emails                                                       |
| `SMTP_PORT`       | No       | `587`              | SMTP relay port                                                                                                         |
| `SMTP_USERNAME`   | No       | -                  | SMTP username. SMTP auth is enabled when both username and password are present                                          |
| `SMTP_PASSWORD`   | No       | -                  | SMTP password. SMTP auth is enabled when both username and password are present                                          |
| `CLIENT_CONFIG_RELAYS` | No     | `https://cae1-1.relay.mydia.dev,https://cae1-2.relay.mydia.dev` | Comma-separated iroh relay URLs served at `/client-config`. Each must be `https` with a host; an invalid value is ignored and logged at boot. See "Changing the relay list" |
| `PLAYER_LOGS_DIR` | No | `player_logs/` beside `SQLITE_DB_PATH` | Where uploaded player log batches are stored, one gzipped NDJSON file per batch |
| `PLAYER_LOGS_MAX_BYTES` | No | `2147483648` | Disk cap for player logs. Over it, the oldest stream batches are deleted first, then the oldest reports |
| `PLAYER_LOGS_REPORT_BUDGET_BYTES` | No | `268435456` | Daily per-address byte budget for `kind: "report"` player log uploads only, shared across every device behind that address. See "Player Log Ingestion" |

### Changing the relay list

`GET /client-config` tells installs which iroh relays mydia operates.
Cloudflare caches the document for up to an hour, so allow that long after
the restart.

It is read at boot, so a change is a ConfigMap patch and a restart:

```bash
kubectl -n metadata-relay patch configmap metadata-relay-config --type merge \
  -p '{"data":{"CLIENT_CONFIG_RELAYS":"https://cae1-1.relay.mydia.dev,https://cae1-2.relay.mydia.dev"}}'
kubectl -n metadata-relay rollout restart deploy/metadata-relay
kubectl -n metadata-relay logs deploy/metadata-relay | grep CLIENT_CONFIG_RELAYS
curl -sS https://relay.mydia.dev/client-config   # Cloudflare edge-caches this response; see "Edge caching" below
```

Keep it in the ConfigMap, not `metadata-relay-secrets`: it is not secret, and
that Secret's keys come from Bitwarden through `infra/secrets`.

### Cache Configuration

The metadata relay supports two caching backends:

#### In-Memory Cache (Default)

**When to use:**

- Local development
- Single-instance deployments
- When Redis is not available

**Characteristics:**

- Fast, zero-latency access
- Cache lost on service restart
- Limited by available RAM
- Maximum 20,000 entries with LRU eviction

**Configuration:**

- No configuration needed
- Simply don't set `REDIS_URL`

#### Redis Cache (Optional)

**When to use:**

- Production deployments
- Multi-instance/horizontal scaling
- When cache persistence across restarts is needed
- When sharing cache between multiple services

**Characteristics:**

- Persistent cache across restarts
- Shared cache for multiple instances
- Configurable eviction policies
- Network latency overhead

**Configuration:**
Set the `REDIS_URL` environment variable:

```bash
# Standard Redis
REDIS_URL=redis://localhost:6379

# Redis with password
REDIS_URL=redis://password@localhost:6379

# Redis with username and password
REDIS_URL=redis://username:password@localhost:6379
```

**Fallback behavior:**

- If Redis connection fails at startup, service falls back to in-memory cache
- Service continues to operate normally with degraded caching
- Connection failures are logged but don't crash the service

### Development Configuration

Create a `.env` file in the project root:

**Without Redis (default):**

```bash
PORT=4001
TMDB_API_KEY=your_tmdb_key_here
TVDB_API_KEY=your_tvdb_key_here
```

**With Redis:**

```bash
PORT=4001
TMDB_API_KEY=your_tmdb_key_here
TVDB_API_KEY=your_tvdb_key_here
REDIS_URL=redis://localhost:6379
```

The `.env.example` file provides a template with all available options.

### Cache TTL and Eviction Policies

The service automatically determines cache TTL based on content type:

| Content Type                | TTL     | Rationale                                |
| --------------------------- | ------- | ---------------------------------------- |
| Movie/TV show details by ID | 30 days | Metadata rarely changes once published   |
| Images                      | 90 days | Image URLs never change                  |
| Season/episode data         | 14 days | Episode data is stable once aired        |
| Search results              | 7 days  | Search results change occasionally       |
| Trending content            | 1 hour  | Trending data changes frequently         |
| Default                     | 30 days | Conservative default for other endpoints |

**In-Memory Cache Eviction:**

- Maximum entries: 20,000
- Eviction policy: LRU (Least Recently Used)
- Background cleanup: Every 15 minutes

**Redis Cache Eviction:**

- TTL-based expiration (automatic)
- No size limits (managed by Redis configuration)
- Configurable via Redis `maxmemory-policy` setting

### Edge caching

Cloudflare sits in front of `relay.mydia.dev` and caches whatever the origin
marks cacheable, via this Cache Rule:

```json
{
  "description": "relay.mydia.dev: cache what the origin marks cacheable",
  "expression": "(http.host eq \"relay.mydia.dev\")",
  "action": "set_cache_settings",
  "action_parameters": {
    "cache": true,
    "edge_ttl": { "mode": "bypass_by_default" },
    "browser_ttl": { "mode": "respect_origin" }
  }
}
```

It lives in the `mydia.dev` zone's `http_request_cache_settings` entrypoint
ruleset and is appended to existing rules, never replacing them.
`bypass_by_default` means a response without a cacheable `Cache-Control` is
not cached, so a route that forgets a header stays uncached. Headers are set
by `MetadataRelay.Plug.Cache` (public on successful cached GETs, with the
entry's remaining TTL) and `MetadataRelayWeb.Plug.PrivateByDefault`
(everything else `private, no-store`).

Use `max-age`, never `s-maxage`: Cloudflare treats `s-maxage` as
`proxy-revalidate`, which disables stale serving.

### Production Configuration

In production, environment variables are managed through the Kubernetes manifests
in `infra/kubernetes/apps/metadata-relay/` — non-secret config in `configmap.yaml`,
credentials in a `secret.yaml` generated from `secret.yaml.example` and applied
with `kubectl apply -f secret.yaml`. See that directory's README for the full
setup and troubleshooting procedure.

**Security Notes:**

- Never commit API keys to version control (`secret.yaml` is git-ignored)
- Use Kubernetes secrets for production deployments
- API keys are loaded at runtime via `config/runtime.exs`
- Keys are not logged or exposed in health checks

## Deployment

### Automated Deployments (Recommended)

The metadata-relay service uses GitHub Actions for automated CI/CD. When you push a version tag, it automatically:

1. ✅ Runs tests and builds the Docker image
2. 📦 Pushes the image to GitHub Container Registry (GHCR)
3. 🚀 Makes the new image available for your deployment target to roll out

#### Creating a Deployment Build

To publish a new deployable image:

1. **Update the version** in `mix.exs` (if desired):

   ```elixir
   def project do
     [
       version: "0.2.0",  # Bump this version
       # ...
     ]
   end
   ```

2. **Commit your changes**:

   ```bash
   git add .
   git commit -m "feat: prepare metadata-relay v0.2.0 release"
   ```

3. **Create and push a version tag**:

   ```bash
   # Format: metadata-relay-vX.Y.Z
   git tag metadata-relay-v0.2.0
   git push origin metadata-relay-v0.2.0
   ```

4. **Monitor the deployment build**:
   - Go to GitHub Actions to watch the build and deployment
   - Your deployment target can pull the new image once it is published

#### Prerequisites for Automated Deployments

No extra deployment secret is required for the GitHub workflow itself. It only needs the default `GITHUB_TOKEN` to publish the metadata-relay image to GHCR.

In production, the relay is rolled out separately by infrastructure automation after the new image is published.

**Validate your setup:**

```bash
# Run the validation script to check everything is configured
cd metadata-relay
./scripts/validate-release-setup.sh
```

**Helpful commands:**

```bash
# Monitor a deployment build in real-time
gh run watch

# View recent workflow runs
gh run list --workflow=deploy-relay.yml
```

#### What Gets Built

Each deployment build creates multi-platform Docker images:

- **Platforms**: `linux/amd64`, `linux/arm64`
- **Registry**: GitHub Container Registry (GHCR)
- **Tags**: `latest`, `X.Y.Z`, `X.Y`, `X` (semantic versioning)
- **Access**: `docker pull ghcr.io/getmydia/mydia/metadata-relay:latest`

### Manual Kubernetes Deployment

Production runs on Kubernetes via the manifests in
`infra/kubernetes/apps/metadata-relay/` (namespace `metadata-relay`, deployment
`metadata-relay`, served at `https://relay.mydia.dev`). New images published to
GHCR are picked up automatically by [Keel](https://keel.sh/), so a manual
deployment is only needed for initial setup or troubleshooting.

See `infra/kubernetes/apps/metadata-relay/README.md` for the full quick-start,
secret setup, updating, and troubleshooting procedure (`kubectl apply -k .`,
`kubectl logs`, `kubectl rollout restart`, etc.).

**Common issues:**

1. **Deployment fails during build:**

   - Check Docker build locally, from the repo root (the Dockerfile `COPY`s
     from `metadata-relay/...`, so it needs the repo root as build context):
     `docker build -f metadata-relay/Dockerfile .`
   - Verify all dependencies in `mix.exs` are available
   - Check the GitHub Actions build logs for `deploy-relay.yml`

2. **App crashes after deployment:**

   - Check pod status: `kubectl describe pod -n metadata-relay -l app.kubernetes.io/name=metadata-relay`
   - View logs: `kubectl logs -n metadata-relay -l app.kubernetes.io/name=metadata-relay`
   - Verify `runtime.exs` is reading environment variables correctly

3. **Health check failing:**

   - Ensure `PORT` in `configmap.yaml` matches the container port the deployment expects
   - Check if the application is listening on the correct port
   - Exec in and test: `kubectl exec -n metadata-relay deploy/metadata-relay -- curl localhost:4001/health`

4. **Authentication errors with TMDB/TVDB:**
   - Verify API keys are set correctly in `secret.yaml`
   - Test keys locally first
   - Check for key expiration or quota limits

## API Endpoints

### Health Check

```
GET /health
```

Returns service status and version:

```json
{
  "status": "ok",
  "service": "metadata-relay",
  "version": "0.1.0"
}
```

### TMDB Endpoints

All TMDB endpoints support query parameters compatible with the TMDB API.

- `GET /configuration` - TMDB configuration
- `GET /tmdb/movies/search?query=...` - Search movies
- `GET /tmdb/tv/search?query=...` - Search TV shows
- `GET /tmdb/movies/:id` - Get movie details
- `GET /tmdb/tv/shows/:id` - Get TV show details
- `GET /tmdb/movies/:id/images` - Get movie images
- `GET /tmdb/tv/shows/:id/images` - Get TV show images
- `GET /tmdb/tv/shows/:id/:season` - Get season details
- `GET /tmdb/movies/trending` - Get trending movies
- `GET /tmdb/tv/trending` - Get trending TV shows

### TVDB Endpoints

All TVDB endpoints support query parameters compatible with the TVDB API v4.

- `GET /tvdb/search?query=...` - Search series
- `GET /tvdb/series/:id` - Get series details
- `GET /tvdb/series/:id/extended` - Get extended series details
- `GET /tvdb/series/:id/episodes` - Get series episodes
- `GET /tvdb/seasons/:id` - Get season details
- `GET /tvdb/seasons/:id/extended` - Get extended season details
- `GET /tvdb/episodes/:id` - Get episode details
- `GET /tvdb/episodes/:id/extended` - Get extended episode details
- `GET /tvdb/artwork/:id` - Get artwork details

### Error Tracking Dashboard

The metadata-relay includes an integrated error tracking dashboard powered by ErrorTracker:

```
GET /errors
```

**Features:**

- View all errors and exceptions from the metadata-relay service
- See crash reports submitted by Mydia instances
- Browse error details including stacktraces and context
- Group similar errors together
- Track error frequency and trends

**Access:** Navigate to `https://your-metadata-relay-domain.com/errors` in your browser.

**Note:** Database migrations run automatically on container startup, so the dashboard is available immediately after deployment.

### Crash Report Ingestion

Mydia instances can submit crash reports to the metadata-relay:

```
POST /crashes/report
```

**Request body:**

```json
{
  "error_type": "RuntimeError",
  "error_message": "Something went wrong",
  "stacktrace": [{ "file": "lib/mydia.ex", "line": 42, "function": "process" }],
  "version": "1.0.0",
  "environment": "production",
  "occurred_at": "2025-11-19T23:00:00Z",
  "metadata": {}
}
```

**Rate limiting:** 10 requests per minute per IP address.

**Rejections:** every rejected crash report or feedback submission logs one
`[Ingest] rejected` warning with the endpoint, status, reason, validation
errors, body size (`bytes`, from `Content-Length`; absent for a chunked
body), content type, user agent and `CF-Connecting-IP`. The body
itself is never logged. Each rejection also increments
`metadata_relay_ingest_rejected_total{endpoint, reason}`, where `reason` is
one of `validation`, `message_too_long`, `not_json`, `too_large`,
`rate_limited` or `store_failed`. Rate-limited requests are counted but not
logged. See `MetadataRelay.IngestRejection`.

```bash
kubectl logs -n metadata-relay "$POD" --since=1h | grep '\[Ingest\] rejected'
```

### Player Log Ingestion

Mydia players upload their logs here when their user shares them from the
player's Diagnostics screen: continuously for a chosen window, or once with
"Send logs now", which returns a code like `LOG-7K2QX9`.

```
POST /player-logs
Content-Type: application/x-ndjson
Content-Encoding: gzip
```

The body is gzipped NDJSON. Line 1 is a meta object
(`{"type":"meta","kind":"stream"|"report","device_id":<uuid>,"device_name",...,"report":<code|null>,"note":<string|null>}`),
every other line a record (`{"t":<epoch ms>,"l":"info","tag":"P2P","msg":"...","sid":"...","src":"dart"}`).
Streams answer `204`, reports `201 {"code":"LOG-..."}`. Limits: 1 MB compressed,
8 MB decompressed, 120 requests a minute per address, 30 per device, 50 MB a
day per device. `device_id` is client-controlled and only UUID-validated, so
that per-device quota alone doesn't stop an address from rotating it; a
`kind: "report"` upload additionally counts against a 256 MiB-a-day budget
shared by every device behind its address (`PLAYER_LOGS_REPORT_BUDGET_BYTES`).
Stream uploads keep only the per-address rate limit above -- a report is a
deliberate, infrequent "Send logs now" upload of a few MB even from a shared
Cloudflare edge, but a stream flood from a rotated device would otherwise be
indistinguishable from many legitimate installs sharing that edge. Stream
batches are kept 14 days, reports 90.

**Reading them** (dashboard basic auth):

- `GET /logs`: devices and reports.
- `GET /logs/raw?device=<id or name>&since=1h&level=warn&tag=P2P,Auth&session=<sid>&grep=text`,
  or `?code=LOG-...`: plain text, journalctl style.
- `./dev relay logs "Work MacBook" --since 2h --level warn` from the repo root,
  with `MYDIA_RELAY_DASHBOARD_USER` and `MYDIA_RELAY_DASHBOARD_PASSWORD` set.

### Player Backup

`/backup/v1` stores end-to-end encrypted player backups: ciphertext slots and
public keys only, so the relay never sees plaintext. Requests are signed with
the device's Ed25519 key. Limits: 4 MiB per slot, 16 members per vault, 120
writes per vault per hour, and a vault with no write for 180 days is deleted.
Files live under `BACKUP_DIR` (default `backup/` beside `SQLITE_DB_PATH`).
The full wire format is in [docs/backup.md](docs/backup.md).

### Update Check

Mydia installs ask for the newest release shortly after boot and weekly.

```
POST /update-check
Content-Type: application/json

{"install_id": "<64 hex chars>", "version": "0.16.0", "arch": "x86_64-pc-linux-musl", "db": "sqlite"}
```

Answers `200 {"latest_version": "0.16.1", "release_url": "..."}`, both `null`
until the hourly read of GitHub's release list has succeeded once. A stable
install is offered the newest stable `vX.Y.Z` release, a beta install the
newest of any kind. Each check upserts one row per install per ISO week into
`update_checks`; no address is stored. A malformed body is `400` and not
recorded. There is no rate limit, for the shared-Cloudflare-edge reason above.

`GET /installs` (dashboard basic auth) shows distinct installs per week and
the latest week split by version, architecture and database.

## Project Structure

```
metadata-relay/
├── lib/
│   ├── metadata_relay/
│   │   ├── application.ex     # OTP application supervisor
│   │   ├── release.ex         # Release tasks (migrations)
│   │   └── router.ex          # HTTP router with Plug
│   ├── metadata_relay_web/
│   │   ├── components/
│   │   │   └── layouts/       # Error page templates
│   │   └── router.ex          # Phoenix router for dashboard
│   └── metadata_relay.ex      # Main module
├── config/
│   ├── config.exs             # Base configuration
│   ├── dev.exs                # Development config
│   ├── test.exs               # Test config
│   ├── prod.exs               # Production config
│   └── runtime.exs            # Runtime environment config
├── priv/
│   └── repo/
│       └── migrations/        # Database migrations
├── test/
│   └── test_helper.exs        # Test configuration
├── mix.exs                    # Project definition and dependencies
├── Dockerfile                 # Container image definition
├── docker-entrypoint.sh       # Startup script with auto-migrations
├── docker-compose.yml         # Local development setup
└── README.md                  # This file
```

## Monitoring and Logging

### Error Tracking

The metadata-relay includes integrated error tracking with the ErrorTracker dashboard:

- **Dashboard URL**: `https://your-domain.com/errors`
- **Automatic setup**: Database migrations run automatically on container startup
- **Features**:
  - Track all errors and exceptions from the relay service
  - Receive and view crash reports from Mydia instances
  - Browse error details with full stacktraces
  - Group similar errors together
  - Monitor error frequency and trends

### Application Logging

The service uses Elixir's built-in Logger for structured logging. Logs include:

- **Request/Response Logging**: Automatic via the Phoenix endpoint's
  `Plug.Telemetry`, one line per request and one per response

  - HTTP method, path, status code
  - Response time

- **Ingest Rejections**: `[Ingest] rejected` warnings from
  `MetadataRelay.IngestRejection` (see Crash Report Ingestion)

- **Cache Events**: Logged by `MetadataRelay.Plug.Cache`

  - Cache hits (`:debug` level)
  - Cache misses (`:debug` level)
  - Cache key generation
  - TTL information

- **TVDB Authentication**: Logged by `MetadataRelay.TVDB.Auth`

  - Token generation (`:info` level)
  - Token refresh (`:info` level)
  - Authentication failures (`:error` level)

- **Error Logging**:
  - HTTP errors with status codes and response bodies
  - Network failures with retry attempts
  - Authentication failures with context

### Log Levels

The service uses standard Elixir log levels:

- `:debug` - Detailed information for diagnosing issues (cache events, request details)
- `:info` - General informational messages (startup, authentication events)
- `:warning` - Warning messages (retry attempts, deprecated features)
- `:error` - Error conditions (failed requests, authentication failures)

### Viewing Logs

**Local development:**

```bash
# Logs appear in console when running with mix
mix run --no-halt

# Or in iex
iex -S mix
```

**Docker:**

```bash
docker-compose logs -f relay
```

**Production (Kubernetes):**

```bash
# Real-time logs
kubectl logs -n metadata-relay -l app.kubernetes.io/name=metadata-relay -f

# Show errors only
kubectl logs -n metadata-relay -l app.kubernetes.io/name=metadata-relay -f | grep ERROR

# Export logs for analysis
kubectl logs -n metadata-relay -l app.kubernetes.io/name=metadata-relay --tail=1000 > relay-logs.txt
```

### Metrics and Telemetry

The service is instrumented with Elixir's Telemetry library for metrics collection.

**Available Telemetry Events:**

- `[:plug, :router_dispatch, :start]` - Request start
- `[:plug, :router_dispatch, :stop]` - Request complete (includes duration)
- `[:plug, :router_dispatch, :exception]` - Request exception

**Key Metrics to Monitor:**

1. **Request Rate**: Number of requests per second
2. **Response Time**: P50, P95, P99 latencies
3. **Error Rate**: 4xx and 5xx responses
4. **Cache Hit Ratio**: Percentage of requests served from cache
5. **TVDB Token Refresh**: Frequency of token regeneration

### Health Checks

The `/health` endpoint provides basic service status:

```bash
curl https://relay.mydia.dev/health
```

Response:

```json
{
  "status": "ok",
  "service": "metadata-relay",
  "version": "0.1.0"
}
```

A `200 OK` status indicates the service is running and able to respond to requests.

### Performance Monitoring

**Cache Performance:**

- Cache is stored in-memory using ETS
- Default TTL: 1 hour
- No size limit (relies on the pod's memory limit — 512Mi by default, see `deployment.yaml`)
- Cache is lost on pod restart

**Recommended Monitoring:**

1. Set up metrics monitoring for:

   - CPU usage
   - Memory usage
   - Request latency
   - HTTP status codes

2. Configure alerts for:

   - High error rates (>5% 5xx responses)
   - Slow response times (P95 > 1s)
   - Memory usage >80%
   - Machine crashes/restarts

3. Monitor upstream APIs:
   - TMDB API quota and rate limits
   - TVDB API quota and rate limits

## Development Workflow

1. Make changes to source files in `lib/`
2. Run `mix format` to format code
3. Run `mix test` to ensure tests pass
4. Test manually by running the server and making HTTP requests
5. Check logs for any warnings or errors
6. Verify cache behavior for frequently accessed endpoints

## Continuous Integration

The project uses GitHub Actions for automated testing and quality checks:

### CI Workflow (Runs on every push/PR)

Automatically runs on changes to the `metadata-relay/` directory:

- ✅ **Tests**: Full test suite with coverage reporting
- 🔍 **Code Quality**: Unused dependency checks, compilation warnings check
- 📝 **Formatting**: Ensures code follows project standards
- 🐳 **Docker Build**: Verifies Docker image builds successfully

### Deployment Workflow (Runs on version tags)

Triggered when pushing tags matching `metadata-relay-v*`:

- 🏗️ **Build**: Creates multi-platform Docker images (amd64, arm64)
- 📦 **Publish**: Pushes to GitHub Container Registry
- 🚀 **Deploy**: Makes a new semver-tagged image available for infrastructure automation to roll out

All workflows must pass before code can be merged, ensuring production stability.

## Status

- [x] Set up project structure (task 117.1)
- [x] Implement TMDB proxy endpoints (task 117.2)
- [x] Implement TVDB proxy endpoints with authentication (task 117.3)
- [x] Add in-memory caching layer (task 117.4)
- [x] Create production Docker configuration (task 117.5)
- [x] Configure and deploy to Fly.io (task 117.6)
- [x] Update Mydia to use self-hosted relay (task 117.7)
- [x] Add monitoring, logging, and deployment documentation (task 117.8)

**Service URL**: https://relay.mydia.dev

## License

Same as the main Mydia project.

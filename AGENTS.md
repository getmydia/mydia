# AGENTS.md

Mydia is a self-hosted media manager for movies and TV shows, in two apps: the server (this repository's root Cargo workspace, `web/` and `Dockerfile`) and the Flutter player (`player/`). The server is one Rust binary (`mydia`): a SeaORM data layer that runs on SQLite or Postgres against the schema the Elixir server created, a REST/OpenAPI API for a TypeScript SPA, and a player GraphQL API. See the [design spec](https://board.mydia.dev/NEXT/pages/169) for goals, decisions and phases.

## Branches

`master` is the Rust server. It replaced the Elixir server in December 2026, by a merge that kept both histories.

- **`elixir`** holds the last Elixir server (0.21) and the Elixir metadata relay that production still runs. It takes only fixes for those two: 0.21.x releases are dispatched from it with its own `release.yml`, and the relay deploys from `metadata-relay-v*` tags on it until the cutover (`docs/relay/cutover.md`). Never merge `elixir` into `master`; port the fix.
- **No Elixir here.** `nix/ci/guards.nix` fails on any Elixir file outside `parity/`. In these docs "Elixir" and "the Elixir checkout" mean the `elixir` branch (a second worktree of this repository, `git worktree add ../mydia-elixir origin/elixir`); the parity tools read it from there. The commit the port tracks is `tracked_mydia_commit` in `parity/slices.toml`.
- **Image.** Every push publishes `ghcr.io/getmydia/mydia:master-<sha>` once the image builds and passes `scripts/docker-smoke.sh` (`ci-docker.yml`), one multi-arch image (amd64 and arm64) for both databases; `:master`, `:master-pg` (the same image with `DATABASE_TYPE=postgres` as its default) and `:next` (its old name) move to it only when the commit's Linux checks pass (`publish-master` in `ci.yml`).
- **Shared crates.** `crates/shared/` is the only copy of what the `elixir` branch keeps in `native/`; the player and the plugin guests depend on it by path. `player/`, `plugins/`, `plugins-extra/`, `crates/shared/mydia_media_names` and the plugin fixtures are outside the root workspace, each crate with its own lock file.

## Directory map

```
crates/
  kernel/      core, db, elixir_upgrade, jobs, events, http, graphql, config, media, net (shared infrastructure)
  features/    one crate per feature slice
  shared/      crates shared with the player and the plugins (p2p core, plugin SDK, media names, subtitle
               sync, the V3 release-name parser), the Cardigann .NET guest and the wasmtime crate that runs it
  server/      the binary: registers features, embeds the SPA, CLI
  relay/       mydia-relay, the metadata relay (its own binary and image; see crates/relay/AGENTS.md)
bench/cardigann/  developer tool: compares both library indexer engines with a real Prowlarr and writes the data of
               the "Verified" badges (never run by CI, not in the image)
web/           TypeScript SPA (src/features/<feature> mirrors crates/features)
player/        the Flutter player (player/CLAUDE.md)
plugins/       WebAssembly plugin guests bundled in the server; plugins-extra/ are published separately
parity/        inventory generator, reports, the GraphQL contract, and the Elixir helpers that drive the Elixir server
Dockerfile     the server image; Dockerfile.relay the relay's (relay-v* tags, docs/relay/cutover.md)
docker/ vendor/  the built-in VPN's helpers and patched gluetun and passt
nix/           the server's Nix package (nix/packages), the NixOS module (nix/module.nix) and flake checks for
               the player, plugins and out-of-workspace crates (nix/ci/README.md)
docs/          user documentation (docs.mydia.dev), and, unpublished, docs/plan, docs/decisions, docs/relay, docs/release.md
site/ infra/   the website and the Kubernetes manifests
```

`Cargo.toml` lists workspace `members` explicitly (no globs). A new crate must be added to `members`, or, when it is not part of the server, to `exclude`.

## Slice rules (spec section 3.2)

A slice is one crate under `crates/features/` owning one product area end to end: domain logic and service API, its SeaORM entities and queries, post-baseline migrations, REST routes and OpenAPI paths, player GraphQL types, job workers and cron, events, settings keys, tests, `PARITY.toml`, and its own `AGENTS.md`. Each exposes one value implementing the kernel `Feature` trait.

1. Slices depend on kernel crates freely.
2. A slice uses another slice only through its public service API, never its entities or tables. The dependency graph has no cycles.
3. Cross-slice reactions go through events where possible.
4. Slices are coarse, roughly one per Elixir context group. Avoid many thin slices.
5. API layers are thin: REST handlers and GraphQL resolvers call the service API and hold no business logic.

Activity log entries (Elixir's `events` table) are published as `mydia_events::activity::ActivityRecord` (topic `activity.record`, audience `Nobody`, so SSE never forwards them); the `system` slice stores them.

Every slice error enum implements `mydia_core::error::Classify`. Inject time through `mydia_core::clock::Clock`.

Settings: a slice declares each key it owns as a `const SettingDef` in `src/settings.rs` (`SettingDef::new(key, stored category, Elixir label, kind).env(..).default(..)`, default copied from Elixir; add `.direct_lookup()` for a key in Elixir's `Schema.Paths` `@direct_keys`, which its runtime config never holds) and returns them from `settings()`; the kernel's `server.*`/`database.*` defs are `mydia_http::kernel_settings()`. `SettingKind` picks the parse semantics: `Bool` accepts Elixir's lenient forms (`yes`/`on`/`no`/`off` too), `StrictBool` is `Loader.parse_boolean/1`'s trimmed, case-insensitive `true`/`false`/`1`/`0` only, `Select` matches its options exactly, and `CaseFoldingSelect` trims and case-folds like Elixir's env enum parsers. `.on_when_declared(&OTHER)` turns an unset bool on when another key is set in the environment or YAML (never by a database row; `flaresolverr.enabled` from its URL). Read a value per request with `config.current().typed(&DEF)` (env, database, YAML, kernel default, then the def default); write only through `mydia_settings::Settings`, which reloads the config. As in Elixir, a stored `config_settings` row that does not cast for its kernel section field is skipped with a warning (`Ignoring unusable config_settings row`, logged once per loaded config); an invalid environment value still fails. List-valued declarations no `Section` models (YAML lists and indexed env vars, such as `indexers:`/`INDEXER_<N>_*`) are validated by the slice that owns them through `Feature::config_validators`, which config load and reload run after the kernel sections: a failing entry refuses boot with a `ConfigError::Section` naming each key and its source instead of being skipped.

Paths: stored paths (database columns, strings passed between slices, API fields) use `/` on every OS. Convert at the filesystem boundary with `mydia_core::paths::{to_stored, to_native}` (`absolute`, `relative` and `expand` work on stored strings; all are the identity on Unix); never store `to_string_lossy()` of a native path.

Old databases: `mydia-elixir-upgrade` (`crates/kernel/elixir_upgrade`) replays the Elixir migrations a database from any release since 0.1 lacks, before `mydia_db::migrate` adopts it (`prepare_database` in `crates/server/src/database.rs`). `scripts/elixir-upgrade/capture.py` regenerates `steps/*.sql` and `scripts/elixir-upgrade/fixtures.py` the test databases in `tests/fixtures/`; both need Docker, and `--check` compares without writing. Never edit those files by hand. An upgraded database keeps tables and inline constraints of its first release, so a new write must work there too (`crates/server/tests/old_databases.rs`).

Config file: `--config`, else `MYDIA_CONFIG_FILE` (the image sets `/config/config.yml`), else `config/config.yml` in the working directory (`mydia_config::default_config_file`). Boot refuses a `SECRET_KEY` or `JWT_SECRET_KEY` that is set but under 32 characters; one that is not set comes from `<data root>/secrets.json`, which a database without users creates and one with users never does (`crates/server/src/secret_keys.rs`; it runs before the migrations and adds the keys to `LoadOptions.env`).

Renamed variables: the Elixir names `SECRET_KEY_BASE`, `GUARDIAN_SECRET_KEY`, `PHX_HOST`, `PHX_IP` and `OBAN_*` are deprecated aliases of `SECRET_KEY`, `JWT_SECRET_KEY`, `URL_HOST`, `LISTEN_ADDRESS` and `JOBS_*` (`DEPRECATED_ENV` in `crates/kernel/config/src/sections.rs`; the new name wins, boot logs the old ones in use). They have no removal date: keep reading them, and write the new names in docs and examples. Two exceptions keep the old names: scripts that start the Elixir server, and the `:latest` Compose file in the README and `site/src/data/compose.ts` until `:latest` is 1.0 (`docs/contributing/releasing.md`).

Data root: `mydia_config::data_root(env)` (`Config::data_root`) resolves `MYDIA_DATA_DIR` (or `--data-dir`, which sets it) non-empty, else macOS `~/Library/Application Support/mydia`, Windows `%ProgramData%\mydia`, Linux `priv/data`. Boot (`run_with`, the CLI's database boot) and `mydia service install` create the root when missing (`ensure_data_root`); `mydia_db::connect` also creates a SQLite file's missing parent directories (as exqlite does; never for in-memory URLs), so a custom `DATABASE_PATH` under a missing directory connects; `mydia service install` writes the absolute data root and config path into the plist/Windows command line. Generated media (covers, thumbnails, posters, avatars) live apart from it, in `generated_media_base()`: `MYDIA_GENERATED_DIR`, else `/data/generated` on Linux where `/data` exists (the container), else `<data root>/generated` (debug builds `priv/generated`). Certificates, the p2p keypair, relay cache, provisioned tools (`<data root>/tools`) and, on macOS/Windows, the default SQLite `mydia_dev.db` derive from it; Linux keeps the relative `mydia_dev.db`.

Array columns (`TextArray`) need the entity's `before_save` re-encode hook; bulk writes and filters on array columns go through a `mydia-db` dialect helper (to be added with the first consumer).

Every `utoipa::path` sets an explicit, globally unique `operation_id` named `<slice>_<verb>_<noun>` (e.g. `accounts_get_me`, `settings_legacy_show`; kernel routes use `http_`). Generated TS types key operations by this id, so a duplicate silently mixes up slices; `every_operation_has_a_unique_operation_id` (crates/server/tests) enforces it.

## Media (`crates/kernel/media`)

`mydia-media` resolves `ffmpeg`, `ffprobe` and `fpcalc` through `find_tool` in order: the explicit setting (`tools.ffmpeg_path`/`tools.ffprobe_path`/`tools.fpcalc_path`), a provisioned copy under `<data root>/tools/`, then `PATH` (with `PATHEXT` on Windows). `configure_tools` holds the process-wide `ToolLookup`, set at server boot and on `settings.config_reloaded`; `Tools::from_env` and fingerprint's `fpcalc` lookup use it. Streaming's command runner also resolves `ffmpeg` through `find_tool`, and its hardware/tonemap probe re-runs on `system.media_tools_changed` (`mydia_events::tools::MediaToolsChanged`, in the kernel so streaming need not depend on `system`), published when a provisioning run installs tools or a config reload reapplies the lookup. The `system` slice owns the pinned build manifest (`src/tools/manifest.rs`, exact URLs + SHA-256), archive verification/extraction (`src/tools/archive.rs`), the `ToolsProvisioner` service and `/api/v1/system/tools*`; extraction stages every wanted binary and commits them atomically only after all are found (restoring the previous binaries on failure), with download and uncompressed-extraction size caps and unique temporary download names (`.download-<index>-<uuid>.<ext>`) cleaned up on failure and, when a crash orphaned them, swept at the start of the next run (under its single-flight guard); the server binary calls `mydia_system::tools::boot_provision(&server.services)` after `run`, so library tests that call `run` never download. It owns every child process through `ManagedChild`: `kill_on_drop(true)`, stdin null, stderr drained into a 5-line tail, and `Drop` kills it, so no ffmpeg outlives the request or session that started it. Spawn ffmpeg only through `Tools::spawn`. A failed run is `MediaError::Failed { exit_code, stderr_tail }`, where `exit_code` (`exit_code(&ExitStatus)`) matches Elixir's `System.cmd/3` status, `128 + signal` on Unix when a signal killed the child. `Tools::run_merged` runs a tool with stderr merged into stdout on one pipe (`stderr_to_stdout: true`, keeping write order) for callers whose parse depends on the combined output, as Elixir's thumbnail duration probe does. `probe`/`keyframe_before` wrap ffprobe, `range::respond` serves a local file with single-range 200/206/416/404 semantics like Elixir's `RangeHelper`, and `mime::for_path` is its extension map. Tests that need ffmpeg use the `test-support` feature (`synth::video`, `require_ffmpeg()`): they return early when ffmpeg is absent, unless `MYDIA_REQUIRE_FFMPEG=1` (set in CI and expected in the dev shell), which makes absence a panic.

## Net (`crates/kernel/net`)

`mydia-net` is the one outbound HTTP client (`reqwest`, rustls with the ring provider). `Client::new(&Config)` follows `Mydia.Net`'s proxy rule for the `other` egress category; `Client::for_category(Egress::Indexers|Metadata|Other, &Config)` selects a category, each with its own `proxy.indexers`/`proxy.metadata`/`proxy.other` switch (default on): `proxy.url` (`MYDIA_PROXY_URL`, else `HTTPS_PROXY`/`HTTP_PROXY`), `proxy.bypass` (`MYDIA_PROXY_BYPASS`, else `NO_PROXY`, curl semantics); loopback, private IPs, single-label names and `localhost` always go direct. `proxy.target = vpn` routes through the built-in VPN's gluetun proxy (`127.0.0.1:<vpn.proxy_port>`): `mydia_net::vpn` holds the gate's readiness, `proxy-authorization` header and refusal reason (written by the `vpn` slice's gate), long-lived clients pick up new credentials without a restart, and a request is refused with `ProxyUnavailable` (never direct) when the VPN is unconfigured, not ready or leaking. `Client::resolve(url, policy)` is `gate::resolve` (the SSRF checks) for a request that client will send: when the VPN carries it, the name is looked up by gluetun's resolver, through a CONNECT to `127.0.0.1:53` over its proxy (`tunnel_dns.rs`), and fails rather than ask the system resolver. The Cardigann guest's requests use it; the plugin gate still calls `gate::resolve`, which always asks the system resolver. `Client::for_proxy(url, headers)` is an explicit always-proxied client for the VPN leak check, and `Client::direct()` is Elixir's never-proxied `:direct` category. Methods take a timeout: `get_json`, `get_text`, `post_json` (any status is an answer), `delete`, `raw(RawRequest)` (any method, query, headers; returns status, lowercased headers and the body bytes; optionally pins one host to a resolved address and caps the response body), and `download_to_file(url, dest, timeout, max_bytes)` (streams a 2xx body to a file within a byte cap, removing a partial destination on failure; used by the pinned media-tool provisioner) and `download_to_file_resume(url, dest, offset, timeout, max_bytes)` (sends a Range for `offset > 0`, appends a 206, restarts on a 200, leaves written bytes for a later resume and returns the total size; used by the debrid fetcher); `get_stream(url, timeout)` returns a 2xx body as a `BodyStream` for a caller that processes it while it downloads and caps it itself (the Cardigann engine download). Every request carries `mydia/<BUILD_VERSION>`. The process environment's proxy variables are read only through the `Config`, never by reqwest itself.

## Kernel HTTP (`crates/kernel/http`)

- Auth extractors (`mydia_http::auth`): `MaybeUser`, `CurrentUser` (401 when anonymous), `AtLeast<R>` with the aliases `EditorUser` (user or admin) and `AdminUser` (403 when below). They resolve the caller once per request through the `Authenticator` that `accounts` provides: `Authorization: Bearer`, then the `mydia_session` cookie, then the API key (`x-api-key`, then `?api_key=`); only the winning credential is checked, and an invalid cookie or bearer is a 401, never anonymous (a bad bearer never falls back to the cookie). The bearer wins so that the `/player` web player, which sends its session JWT as a bearer while the browser adds the cookie, is bearer-authenticated and CSRF-exempt. Rejections use Elixir's `{"error", "message"}` bodies. `AuthFailure::Internal` renders a 500 in the `ApiError` shape: a database error while resolving a cookie, bearer, API key or calendar feed token is logged and returns it (Elixir raises), never anonymous. A handler that changes state for a signed-in user must take one of these extractors.
- Media tokens (`mydia_http::media_auth`): `StreamUser` (stream, HLS, subtitle routes) and `DownloadUser` (the offline-download file) are `MediaUser<P>` and the only extractors that accept a paired device's media token. Regular credentials win; otherwise the token is a Bearer that failed as an access token, then `?token=`; media-token requests are CSRF-exempt. `Authenticator::media_token` (accounts) checks it, with remote access and device state from the `mydia_accounts::hooks::DeviceDirectory` hook (remote_access). Failures are `MediaAuthFailure` with `MediaAuth`'s bodies. `Principal::device_id` is the paired device (access token `device_id` claim or media token `sub`).
- CSRF: a cookie-authenticated request with a method other than GET, HEAD or OPTIONS needs `x-mydia-csrf: 1` (`CSRF_HEADER`), checked in the extractors; otherwise 403 `Missing CSRF header`. Bearer and API-key requests are exempt; the generated SPA client always sends it. Form routes outside `/api` (`POST /auth/local/login`, `POST /auth/login/totp`) take no auth extractor and use a login-CSRF guard on `Sec-Fetch-Site`/`Origin`/`Referer` instead.
- Stream links (`GET /stream/{token}/{filename}`) authenticate by their signed token alone; the route reloads the token's user with `Authenticator::stream_link(user_id)` (`AuthMethod::StreamLink`) on every request.
- Origins: `public_origin(&ServerConfig)` for links the server hands out (feed URLs); `request_origin(uri, headers)` for links that must work for whoever asked (as Elixir after `Plug.RewriteOn`); `ClientIp` is the socket peer (no `X-Forwarded-For`).
- CORS: any origin (`*`), headers `content-type`, `authorization`, `x-request-id`, methods GET/HEAD/POST/PUT/DELETE/OPTIONS, no credentials — Elixir's `Corsica` before the router, except plugin page paths (`/plugins/{slug}/app*`) that answer their own preflight.
- Server boot (`crates/server/src/lib.rs`): the TCP listener and the HTTPS listener bind on `LISTEN_ADDRESS` (`::`, `0.0.0.0`, a dotted IPv4, or unset = `0.0.0.0`) instead of `HOST`. With the player on, boot ensures the self-signed certificate (`mydia_remote_access::certificates` under `mydia_config::data_root`) and serves HTTPS on `HTTPS_PORT` (default 4443); with the player off neither exists. Boot applies the tool lookup (`mydia_system::tools::apply_lookup`) and a task watches `settings.config_reloaded` to rebuild it and ask `ToolsProvisioner` to recheck; the provisioner publishes `system.media_tools_changed` when a run installs tools or a reload reapplies the lookup, and streaming re-probes. `MYDIA_DEBUG=true` enables debug logging (`logging::log_filter_for`). Before migrations, `mydia_db::backup` takes the SQLite `VACUUM INTO` snapshot (skip with `SKIP_BACKUPS`, warn on Postgres, keep the last 10, verify the SQLite header, boot on despite failure); shutdown and the CLI's database commands end with `Db::close`, which folds the SQLite write-ahead log into the database file, so a stopped server's file can be copied on its own; `mydia_db::table_archive` dumps tables to durable NDJSON for destructive migrations. Internal (`500`) HTTP responses (including caught panics, never expected 4xx or deliberate 503s) feed the system `ErrorTracker` through `error_tracker::track` with `MydiaWeb.ErrorTrackerFilter`'s redaction (iCal feed path, sensitive query keys, `authorization`/`cookie`/`set-cookie`/`x-api-key` headers). With `MYDIA_METRICS_ENABLED`, boot registers `mydia_http::metrics::HttpMetrics` and the outermost layer (`mydia_http::metrics::track`) times each request for `GET /metrics` by its matched route pattern; a fallback's answer is not counted. Requests are traced by `mydia_http::trace_layer()`, which logs a 503 at debug and every other 5xx as an error. Anything else reports unexpected failures through the kernel `mydia_core::error_report::ErrorReporter` hook (`services.get::<dyn ErrorReporter>()`, implemented by `system`): the job engine reports every failed attempt, and a per-item rescue uses `error_report::catch_panic`.
- CLI: the `mydia` binary (also built as `mydia-cli`) has `serve`, `openapi`, `user list|add|delete|reset-password|set-role|reset-2fa`, `plugin install <wasm> <manifest> [--approve]` and `service install|uninstall|start|stop` (launchd user agent on macOS, Windows SCM service; unsupported elsewhere), matching `Mix.Tasks.Mydia.User` / `Mydia.Plugins.CLI`: boot the database/config (migrations and backup), prompt for missing passwords, non-interactive flags, Elixir messages and exit statuses, through the slices' public service APIs. `plugin install` first posts to the running server's authenticated local admin channel: a loopback-only ephemeral listener whose address and random token sit in `admin_channel.json` (mode 0600) under the data root and which the server removes on shutdown, so the plugin is live without a restart; with no channel file or connection the CLI falls back to the offline database install, while an answer the server refuses fails without installing offline. `--data-dir` is the global form of `MYDIA_DATA_DIR`; `--windows-service` is the hidden SCM entry that reports service status and turns Stop/Shutdown into the server shutdown future. The binary calls `boot_provision` after `run`; `mydia service` never boots the database.
- Services and hooks: `Feature::provide` registers trait objects in `Services` (`services.insert::<dyn Trait>(Arc)`), and handlers look them up from `AppState.services`. A slice that must call "up" the dependency graph does it through a trait defined by the lower slice or the kernel: `mydia_http::auth::Authenticator` (accounts), `mydia_system::hooks::BuiltInHealthSource` (downloads, the built-in torrent client's alerts), `mydia_library::hooks::DownloadActivity` (downloads, for the listing's Downloading status), `mydia_library::hooks::EpisodeKeeps` (collections, carrying Smart Space keeps through the TV provider switch's transaction and keeping an episode restored from a Smart Space cleanup), and the player GraphQL's `WatchState`/`MediaPreferences` (streaming), `SubtitleTracks` (subtitles), `FavoriteState`/`SearchExtras`/`SectionExclusions` (collections) and `LibraryPathDirectory` (settings) and `CuratedLists` (metadata, for `trendingInLibrary`). Kernel hooks that `accounts` implements: `Authenticator` (including `media_token`, `stream_link` and the plugin frame `credential_fingerprint`) and `SessionProfiles` (`profile`, `issue_session_token`, for the `/player` shell); `remote_access` implements `accounts`' `DeviceDirectory` and `system`'s `InstanceIdentity`. Phase 2 added these edges (all acyclic): `streaming`, `subtitles`, `collections` and `remote_access` depend on `library` (visibility, playable files, artwork); `streaming` on `subtitles` (session VTT and bitmap tracks; `subtitles` never depends on `streaming`); `remote_access` on `streaming`, `accounts`, `settings` and `system`. Phase 3: `collections` on `streaming`, `downloads`, `accounts` and `system` (Smart Space's inputs, through their public APIs); `downloads` on `vpn` (whether torrents may use the tunnel); `plugins` on `system` (a plugin's rows in the activity log).
- Events and SSE: slices publish typed events on `EventBus` (`Event::TOPIC`, `Event::audience()`); `GET /api/v1/events?topics=a,b` streams them as Server-Sent Events to signed-in users the audience admits (`Everyone`, `MinRole`, `UserOrMinRole`, `Nobody`), with a resync event after lag. Topics so far: `accounts.restrictions_changed` (`mydia_events::access::RestrictionsChanged`, in the kernel so lower slices such as streaming can react), `system.media_tools_changed` (`mydia_events::tools::MediaToolsChanged`, in the kernel for the same reason; `Nobody`, so streaming re-probes without exposing it), `vpn.status_changed` (`mydia_events::vpn::VpnStatusChanged`, in the kernel so `system` can react without depending on `vpn`; admins; the health-alert watcher re-gathers at once and the settings and downloads pages refresh), `downloads.built_in_status` (`mydia_events::built_in::BuiltInStatusChanged`, in the kernel for the same reason; everyone, no payload), `library.item_updated`, `library.scan_started`/`scan_completed`/`scan_failed` (admins), `settings.config_reloaded`, `settings.library_paths_changed`, `activity.created`, `streaming.session_started`/`session_updated`/`session_ended` (admins), `streaming.job_updated` (everyone signed in; a detail page shows a file's pre-transcode progress), `streaming.thumbnail_generation_started`/`_progress`/`_completed`/`_cancelled` (`Nobody`), `remote_access.claim_consumed` (the user and admins), `plugins.log_added` (admins; one per stored plugin log line, for the logs modal's live tail), `metadata.item_action_finished` (the user who started it and admins), `indexers.item_search_finished` (users and up; an automatic search a detail page started), `indexers.cardigann_engine` (admins; the active Cardigann engine and the switch to another), `jobs.started`/`jobs.finished` (admins), `download.started`/`download.updated`/`download.completed`/`download.failed`/`download.imported`/`download.grab_completed`/`download.grab_failed`/`download.grab_duplicate`/`download.external_updated` (everyone signed in; downloads publish their lifecycle on the bus as well as the `activity.record` ledger); `activity.record` is `Nobody`. The SPA refreshes queries with `registerEventInvalidations(topic, queryKeys)`.

## Jobs (`crates/kernel/jobs`)

`mydia-jobs` replaces Oban in-house on the `oban_jobs` table (decision record `docs/decisions/0001-jobs.md`; details in `crates/kernel/jobs/AGENTS.md`). To add a worker in a slice:

- Declare `pub const MY_WORKER: WorkerDef = WorkerDef::new("Mydia.Jobs.MyWorker").queue("media").max_attempts(3).unique(Unique::new().keys(&["id"]));`, using the Elixir module name and its `use Oban.Worker` options. The queue must be one of `mydia_jobs::QUEUES` (Elixir's 16).
- Implement `Worker` with `#[mydia_jobs::async_trait]`: `fn def(&self) -> &WorkerDef` and `async fn perform(&self, job: &Job) -> Outcome` (`Ok`, `Error(reason)`, `ErrorTerm(term)`, `Exception { kind, message }`, `Snooze(secs)`, `Cancel(reason)`, `Discard(reason)`; a `Result<(), E: Display>` converts; `ErrorTerm` records an inspected Elixir term such as `:file_not_found` and `Exception` a raised exception's banner such as a `FunctionClauseError`, both retrying like `Error`). Override `backoff` for a custom `backoff/1`.
- Return it from `Feature::workers(&self, state: &AppState)` and cron entries from `Feature::cron()` as `CronEntry::new("0 */6 * * *", MY_WORKER).args(json!({..}))` (UTC, no catch-up).
- Enqueue through `state.services.get::<mydia_jobs::Jobs>()`: `insert(MY_WORKER.new_job(args))` returns `Inserted { job, conflict }`; `insert_in(&txn, ..)` joins a `Db::write_txn`; `insert_all` ignores unique options, as Oban's. `NewJob` overrides per insert: `.schedule_in(secs)`, `.scheduled_at(dt)`, `.unique(..)`, `.no_unique()`, `.queue(..)`, `.priority(..)`, `.meta(..)`. `Unique::new()` is Oban's default (60 s on args, queue, worker; every state but cancelled/discarded); `.infinity()`, `.period(s)`, `.fields(&[UniqueField::..])`, `.keys(&[..])`, `.states(UniqueStates::..)`, `.timestamp(..)` give the other forms.
- The engine starts after every feature's `after_start` (put work that must precede any job there) and stops before the features' `stop`. Events: `jobs.started`, `jobs.finished` (admins). A fetch claims only rows whose worker some feature registers; rows of other (not yet ported) workers stay untouched in their state.

## Kernel GraphQL (`crates/kernel/graphql`)

The player schema is one async-graphql schema. Each slice that owns player fields has `src/graphql.rs` with `XQuery`/`XMutation` (`#[derive(MergedObject, Default)]`), merged by `crates/server/src/graphql.rs` into `RootQueryType`/`RootMutationType`; add a slice's objects to the tuple there. Served at `GET`/`POST /api/graphql` (GraphiQL at `/api/graphiql` in debug builds). The Elixir contract is snapshotted in `parity/graphql/` by `scripts/sync-graphql-contract.sh <mydia-repo> <commit>` (the schema, the Library API schema `library.graphql`, the player's own documents under `parity/graphql/player/` and the commit in `COMMIT`); `crates/server/tests/player_contract.rs` compares the whole SDL, validates every player document and runs them on the fixture library. The whole player schema ships in Phase 2, including the fields `library`, `accounts`, `collections` and `system` own. Player auth: `MediaUser` extractors accept a paired device's media token on stream, HLS, subtitle and download-file routes only; GraphQL takes a cookie, bearer or API key.

- Context: every request carries `GqlCtx { state, principal, source, device_profile }`; resolvers use `CtxExt` (`ctx.gql()`, `ctx.user()?`). Every root field except `login`, `verifyTotp`, `refreshMediaToken`, `refreshAccessToken`, `serverCompatibility`, and the anonymous-empty playback rails `continueWatching`, `upNext` and `unwatched` (Elixir's `DiscoveryResolver` answers `[]` when signed out) carries `#[graphql(guard = "RequireAuth")]` (message `Authentication required`); a resolver refusing access returns `errors::unauthorized()`. `errors::message_with(msg, details)` is Elixir's `{:error, message:, details:}`: `details` sits at the top level of the error object.
- Errors: `errors::absinthe_compat` (run by the executor) rewrites validation texts to Absinthe's and nulls failed fields in `data`; `errors::to_json` writes the body. async-graphql never propagates a failed non-null field to its parent, so a field that can fail must be nullable as in Elixir. `errors::ComplexityLimit` is Absinthe's `max_complexity: 200` (skipped for `Source::P2p`); `ComplexityLimit::with_root_costs` adds per-root-field costs (the Library API schema, `library_api`, a second schema at `/api/library/graphql` with its own `x-api-key` auth through `Authenticator::library_api_key`).
- `node_id` (`movie:<id>`, `season:<show>:<n>`, ...; only `Season.id` and `node(id:)`), `cursor::paginate` (Elixir's in-memory pagination; edge cursors page-relative, `pageInfo` absolute; `PageInfoData` is plain data, the GraphQL `PageInfo` type belongs to `library`), scalars `GqlDateTime::{secs, usec}` and `GqlDate`, `sdl::{canonicalize, diff, definitions}` for SDL gates.
- p2p: `GraphqlHandle` (registered in `Services` before any `provide`, filled when the router is built) gives the `GraphqlExecutor`.
- Resolvers must be `async` (async-graphql); test files allow `clippy::unused_async`.

## UI parity against Elixir

`scripts/ui-parity.sh` compares the SPA against the Elixir LiveView UI at the commit in `crates/kernel/db/baseline/BASELINE.toml` (screen-by-screen screenshots, text/controls model, interactive states). It seeds through `parity/elixir/ui-seed.exs`, caches Elixir baselines under `~/.cache/mydia-rs-ui`, and writes per-run artifacts under `web/visual/out/`. `--live` compares both apps directly and refreshes baselines; without it the cached Elixir baselines are used. The screen catalog and its coverage guard live in `web/visual/` (see `web/visual/README.md`); the curated gap register is `docs/plan/ui-parity-gaps.md`. The differential run needs the Elixir checkout and is local/manual like `scripts/relay-replay.sh`; the catalog coverage test runs in `pnpm -C web test`.

## Tests

```
cargo nextest run --workspace                      # all tests
cargo nextest run -p mydia-core                    # one crate
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
cargo shear                                        # unused dependencies
scripts/check_rust_dead_pub.py                     # pub items nothing names
scripts/check_rust_size_budget.py                  # functions over the size limits, per crate
```

Lint exceptions are `#[expect(<lint>, reason = "...")]`, never `#[allow]` (`clippy::allow_attributes`), so a stale one fails; a lint that fires in one configuration only is written `#[cfg_attr(not(test), expect(...))]`. rustc does not report unused `pub` items, so `check_rust_dead_pub.py` fails on one in the server's crates that no Rust code names: delete it, or keep it with `// unused-pub: <reason>` above it. A function over 100 lines or 7 arguments needs an `#[expect]` of its own (`clippy::too_many_lines`, `clippy::too_many_arguments`; never an inner `#![allow]`), and `rust-size-budget.toml` holds how many each crate may have outside tests: split a new one instead of raising its crate's number, and after removing one run `scripts/check_rust_size_budget.py --update`. A dependency listed only to turn on a feature goes in that crate's `[package.metadata.cargo-shear] ignored`.

Each crate builds its integration tests as one binary, `integration`: `Cargo.toml` sets `autotests = false` and a `[[test]]` with `path = "tests/main.rs"`, and `tests/main.rs` lists every `tests/*.rs` as `#[path = "<file>.rs"] mod <file>;` (so `include_str!` paths stay relative to `tests/`) and declares the shared helpers (`mod common;`, `mod support;`) once, which the files reach as `use crate::common;`. One binary per file linked a full copy of the dependencies per file, hundreds of GB of `target/` over time. A new test file must be added to `tests/main.rs`; `integration_tests_are_one_binary` (mydia-server) fails otherwise. Run one file's tests with `cargo nextest run -p <crate> --test integration <file>::`.

Test and run switches for the player (Phase 2):

- `MYDIA_REQUIRE_FFMPEG=1` makes missing ffmpeg a failure instead of a skip (CI and the dev shell set it); run the full suite with it.
- The relay's Redis tests each start their own `redis-server` (on `PATH` in the dev shell) and skip without one; `MYDIA_REQUIRE_REDIS=1` (CI) makes its absence a failure.
- `MYDIA_TEST_P2P=1` enables `tests/p2p.rs::two_hosts_end_to_end_graphql` in `mydia-remote-access` (two real iroh hosts on loopback, no relay). Otherwise no test starts an iroh host or touches the network, and server tests set `ENABLE_REMOTE_ACCESS=false`.
- `ENABLE_PLAYER` (default on; `false` or `0` turns off `/player`, `/api/graphql`, the stream, HLS, playback and download routes, thumbnails and `/api/player/v1`, answering 404) and `ENABLE_REMOTE_ACCESS` (default on, and only while the player is on). `MYDIA_PLAYER_WEB_DIR` is the Flutter web build `/player` serves, by default the one compiled into the binary from `MYDIA_EMBED_PLAYER_DIR` (the image and the release binaries have it; none: 404). `P2P_KEYPAIR_PATH` (else `$MYDIA_DATA_DIR/p2p_keypair.bin`) is the p2p identity: reuse an Elixir install's file to keep its node id.
- `scripts/replay.sh --requests parity/replay/player.toml` replays the player GraphQL and routes against Elixir (see "Differential replay").

`ci-platforms.yml` also runs the suite natively on Windows (the `native` job, `Server / test-windows-latest` and `Server / clippy-windows-latest`) on every push to `master`, and on a pull request only when it touches Windows-specific code or a lock file; a failure there does not hold back the Linux image, and `release-server.yml` runs it on macOS (arm64), which no push or pull request does because macOS runners are scarce: clippy and nextest over the workspace except `mydia-relay`, with ffmpeg installed. Gate a test that needs Unix-only APIs with `#[cfg(unix)]`; build expected stored paths with `mydia_core::paths::to_stored`, not `display()`.

Database tests run on SQLite always, and on Postgres when `MYDIA_TEST_POSTGRES_URL` is set and a server answers there. The dev shell sets it to the worktree's own server, which runs under `devenv up` (below); start it with `devenv up -d postgres` before running database tests. When nothing answers on the worktree's own port, shell entry reuses another worktree's answering Postgres of the same repository (its port is derived from its path), exports that URL and prints which server it picked; when no server answers anywhere it prints a warning that database tests will run on SQLite only. `scripts/test-postgres-url` prints the resolved URL (exit 1 when none answers), and Claude sessions re-resolve it before every command (`scripts/agent-env`). CI starts its own server and sets `MYDIA_REQUIRE_POSTGRES=1`, which makes a missing URL or server a failure.

## Dev environment (devenv)

`devenv.nix` (with `devenv.yaml` and `devenv.lock`) defines the dev environment (Linux only): the toolchain from `rust-toolchain.toml`, nextest, mold, kache, Node 24, pnpm, Postgres 17, `redis-server`, ffmpeg and Playwright's Chromium, and outside CI the player's tools (Flutter from `player/.fvmrc`, wasm-pack, rqbit) and the git hooks. Enter it with `direnv allow` (`.envrc`) or `devenv shell`; without either, run commands as `devenv shell -- <command>`. Entering it starts nothing. `devenv up` starts everything: this worktree's Postgres, `mydia serve` (`processes.mydia`, on `PORT`) and Vite (`processes.vite`, on `VITE_PORT`, after `pnpm -C web install`); `devenv up -d postgres` starts only the database, `devenv processes down` stops them all. CI runs the server jobs (`ci-server.yml`) in the same shell and the player, plugin and guard checks through the flake (`nix/ci/`). Claude Code sessions load it through the SessionStart hook in `.claude/settings.json` (`scripts/agent-env`, which caches each worktree's exports in `.devenv/agent-exports.sh` through `scripts/devenv-exports`); a command run in a different worktree from the one the session started in gets that worktree's environment. In a cloud session (`CLAUDE_CODE_REMOTE=true`), whose container lacks devenv, the hook installs it in the background instead (`scripts/cloud-setup`; wait with `flock .devenv/cloud-setup.lock true`), and `scripts/cloud-postgres` starts Postgres, which refuses to run as root under `devenv up`. The SessionEnd hook (`.claude/hooks/stop-worktree-devenv.sh`) stops what `devenv up` started in a `.claude/worktrees/` checkout.

Each git worktree is its own devenv project, with its state under `.devenv/` (gitignored):

- **Ports.** `PORT` (used by `mydia serve`) is `20000 + (first 8 hex digits of sha256(worktree path) mod 400) * 10`, computed in `devenv.nix`. `VITE_PORT` (used by `pnpm -C web dev`, which proxies `/api` to `PORT`) is `PORT + 1`, and `MYDIA_PG_PORT` is `PORT + 2`. `devenv.yaml` sets `strict_ports`, so a port another program holds is an error, never a silently different port.
- **Postgres.** Each worktree has its own server, run by `devenv up` (data in `.devenv/state/postgres`, listening on `127.0.0.1:$MYDIA_PG_PORT`, trust auth on loopback, `fsync=off` because its data is disposable: delete that directory to start over). `MYDIA_TEST_POSTGRES_URL` (`postgres://postgres@127.0.0.1:$MYDIA_PG_PORT/postgres`) is always set, but on shell entry `scripts/test-postgres-url` resolves the URL database tests actually use: this worktree's server if it answers, otherwise another worktree's answering Postgres of the same repository (the shell exports that URL and prints `using ...`), otherwise the URL stays at this worktree's port and the shell warns that database tests will run on SQLite only. An explicit `MYDIA_TEST_POSTGRES_URL` naming a server outside the repository's worktrees is never replaced. `devenv shell -- scripts/test-postgres-url` prints the choice and exits 1 when none answers; `devenv up -d postgres` starts this worktree's server. Bare `psql` opens the `mydia_dev` database. `processes.mydia` runs `mydia serve` on SQLite in `.devenv/state/mydia_dev.db`, or with `DATABASE_TYPE=postgres` on the `mydia_dev` database. Entering the shell stops a server the old `scripts/dev-pg` left running on the same port (`.dev/pg`; delete `.dev/` afterwards); until then `devenv up` reports that port in use. `processes.mydia` generates its `SECRET_KEY` and `JWT_SECRET_KEY` once per worktree (`.devenv/state/mydia-secrets`) unless the environment sets them.
- **target/.** Every worktree builds into its own `target/`, so no build waits for another worktree's cargo lock and deleting a worktree frees its build. On first shell entry a linked worktree without `target/` gets a copy of the main checkout's `target/debug` (`scripts/seed-target`, the devenv task `mydia:seed-target`): `cp --reflink=auto` under cargo's lock, so on btrfs or XFS it is instant and shares disk blocks until a crate is rebuilt, and the first build compiles only what differs between the checkouts. Cargo never deletes old artifacts, so a long-lived `target/` (the main checkout's above all) grows with every dependency, feature and flag change: `cargo clean` it now and then.
- **kache.** Outside CI the shell sets `RUSTC_WRAPPER` to kache (`pkgs.kache`) and puts its shims (`cargo`, `cc`, `rustdoc`, ...; not `clang`, which Dart's build hooks need to be a real compiler) first on `PATH`, so compiler outputs are cached in `~/.cache/kache` and shared by every worktree and checkout; kache's Cargo shim also seeds a new `target/` from units another checkout built. `kache stats --last-build` and `kache explain` inspect a build, `kache clean --stale 14d` frees old targets, `kache daemon stop` stops the background daemon, and `KACHE_DISABLED=1` bypasses kache for one command. The first edit to a crate in a restored target rebuilds it and its dependents incrementally (not from cache) until incremental state exists. In CI the shell leaves kache out (`CI` is set): the cargo jobs restore their compiled dependencies from the Actions cache instead (`.github/ci.md`, "The Actions cache budget").
- **Overrides.** `devenv.local.nix` (gitignored) is merged into `devenv.nix`, for example `{ env.PORT = "31330"; }` when two worktrees land on the same slot; the other ports follow `PORT`.

Dev builds compile the dependencies with `opt-level = 1` and keep only line tables (`[profile.dev]` in `Cargo.toml`); set `CARGO_PROFILE_DEV_DEBUG=true` for full debug info. The dev environment's tests are `devenv shell -- scripts/test-dev-env.sh [case...]`.

## Releases

Releases are cut from `master` by `.github/workflows/release.yml`, which is draft-first and dispatched by hand: it builds against an existing draft release pinned to a full commit SHA, and GitHub creates the tag when it publishes (steps in `docs/contributing/releasing.md`). Every release carries the server as `mydia-server-{linux-x64,linux-arm64,macos-arm64}.tar.gz`, `mydia-server-windows-x64.zip` and `SHA256SUMS`: one binary with the admin UI and the web player embedded, packed and attested by `release.yml`'s `server-archives` job (`scripts/package-server.sh`), after `scripts/server-smoke.sh` ran it on its own platform. The web player is built once, by Nix (`.#mydia-web-player`, `build-player-web.yml`), and shared as the `player-web` artifact with both image architectures (the `Dockerfile`'s `player-web` build context) and the macOS and Windows builds. The Linux binaries are the image's own, exported from the `Dockerfile`'s `release-files` stage; the macOS and Windows ones come from `release-server.yml`, which `release.yml` calls once per platform at the pinned commit. It is not devenv-based: `web` builds `web/dist`, `macos-test` runs the suite on macOS, and `macos` and `windows` build, sign and smoke-test the binaries. Dispatched by hand (inputs `platform` and `version`) it builds a branch and never touches a release. `relay-v*` tags stay with `relay-release.yml` (see `docs/relay/cutover.md`). Builds get `BUILD_VERSION` (the tag without `v`) and `BUILD_COMMIT` (the pinned commit) through the environment at compile time: `mydia_http::build_version()` is the bare version used for OpenAPI `info.version`, `mydia_http::server_version()` the display string (`<version>*<sha7>`, used by `--version`, `/api/v1/health`, `serverCompatibility` and `mydia_build_info`), and `mydia_system::compat::release_version()` the bare version used by update-check. Cargo.toml versions are not bumped per release. Secrets are repository Actions secrets: Apple (`MACOS_CERTIFICATE`, `MACOS_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD`, shared with the player) are required for a release, so missing ones fail the `macos` job and block publishing; Windows (`WINDOWS_CERTIFICATE_PFX`, `WINDOWS_CERTIFICATE_PASSWORD`) are optional, so an unsigned Windows binary is allowed, while a PFX without its password fails a release. Secrets, and the checks to run on a published release: [`docs/release.md`](docs/release.md); spec: https://board.mydia.dev/NEXT/pages/180, plan: https://board.mydia.dev/NEXT/pages/181.

## SPA (`web/`)

React + TypeScript (Vite), TanStack Router and Query, Tailwind 4 + daisyUI 5. `pnpm -C web build` writes `web/dist`, which the `mydia` binary embeds; debug builds fall back to a placeholder, release builds require the real dist.

- Feature folders mirror slices: `web/src/features/<slice>/` with its pages, tests and a `routes.tsx` registered in `web/src/router.tsx`.
- Call the API only through the generated `api` client (`web/src/api/client.ts`, openapi-fetch) inside TanStack Query hooks. No hand-written `fetch`, no hand-written response types.
- After changing a Rust handler or its OpenAPI schema, run `pnpm -C web gen:api` and commit `web/src/api/schema.d.ts` (CI fails if it is stale).
- Translations ([`web/i18n/README.md`](web/i18n/README.md)): every text a user sees goes through `t()`/`pt()`/`nt()`/`npt()` (`useT()` in components, `web/src/i18n`) with the English text as a literal msgid; text in a table is marked with `msgid()`, and a server message is shown with `errorText()` or `serverText()`. After changing UI text run `pnpm -C web i18n:extract` and commit `web/i18n/*.pot`; `web/i18n/i18n.test.ts` fails on a stale template and on untranslated English in JSX. Weblate writes the `.po` files (never edit them by hand), and the Vite plugin `web/i18n/plugin.ts` builds the catalogs from them, so no generated catalog is committed.
- Shell and auth (`web/src/app`): pages needing a signed-in user are children of the `authed` layout route in `router.tsx` (guarded by `requireAuth()`); `/admin/*` routes add `beforeLoad: requireAuth("admin")`. Use `useMe()` for the user (`signedIn()` drops every cached query but `bootstrap`, so a new sign-in never shows the last user's data), `RequireRole` to hide UI by role, `registerEventInvalidations(topic, queryKeys)` to refresh queries on live events, `ADMIN_HUBS` (`adminNav.ts`) for the admin pages (a hub with one page, such as Plugins, shows no tabs), `useEventPayload(topic, fn)` to act on a live event's payload (e.g. the activity feed's live insert), and `posterUrl`/`backdropUrl`/`stillUrl`/`profileUrl` (`app/media.ts`) for images. Component tests render the whole app with `renderApp(path)` and stub the API with `stubApi({...})` from `web/src/test/app.tsx`.
- Lint and format: Biome (`web/biome.json`, pinned exactly in `package.json`) owns formatting (width 100, double quotes, semicolons, trailing commas), import order and lint rules (`recommended` plus stricter ones: no `any`, no `!` non-null assertions outside tests, block statements, exhaustive hook deps, no floating or misused promises, no `console` outside tests). `pnpm -C web lint` (`biome ci`, warnings fail) must pass before committing and runs in CI; `pnpm -C web fix` applies formatting, import order and safe fixes. Never turn a rule off for the codebase to get a check through: suppress one spot with `// biome-ignore lint/<group>/<rule>: <reason>` (in JSX, `{/* biome-ignore ... */}`). Markup that mirrors Elixir's LiveView for UI parity and trips an a11y rule is suppressed this way with the reason `mirrors Elixir markup (UI parity)`. Generated files (`src/api/schema.d.ts`, `*.generated.ts`) are excluded. Mechanical reformat commits go in `.git-blame-ignore-revs` (`git config blame.ignoreRevsFile .git-blame-ignore-revs`).
- Checks: `pnpm -C web lint`, `pnpm -C web test` (Vitest), `pnpm -C web build`, `pnpm -C web e2e` (Playwright; starts `mydia` on a temp SQLite DB and serves the built dist, so build first). The dev shell provides Chromium. `@playwright/test` is pinned to nixpkgs' Playwright, so bump both together: the shell warns when they differ. `MYDIA_E2E_CHROMIUM` still overrides the browser.
- e2e projects run `setup` (creates the admin) → `seed` (`e2e/seed.ts` loads `e2e/fixtures/library.sql`, Elixir encodings, into the server's SQLite file `MYDIA_E2E_DB` with `node:sqlite`, Node ≥ 22.5) → `app`.

## Simplified code

Wherever code simplifies, approximates or stubs Elixir behaviour (a reduced parser, partial semantics, missing edge cases, a fail-closed shortcut, a stub, a timer instead of a job), mark it on that code with `// SIMPLIFIED(<ledger surface id or slice>): <what differs from Elixir and what a full port needs>`, and start the matching sentence in the ledger entry's `notes` with `SIMPLIFIED:`. Such an entry is not `verified` unless the simplification is unobservable, in which case the entry says why in `unobservable = "<reason>"`. `rg 'SIMPLIFIED'` lists them all, for the sweep before cutover.

## Wiring checks

`parity check` also checks that code is connected, not only that it compiles and passes its own tests (`parity/src/wiring.rs`; "code" is production code: outside `tests/`, `benches/`, `examples/` and before a file's first `#[cfg(test)]`):

- A `SIMPLIFIED(<id>)` marker on a `verified` entry, or a `verified` entry whose notes contain `SIMPLIFIED:`, fails unless the entry has `unobservable`.
- A `SettingDef` const no code reads (`&NAME`, `NAME.<field>`, or its key as a string literal outside its definition) fails unless it carries `.unconsumed("<what is missing>")`; a `verified` `config:<key>` entry for such a key fails.
- A `WorkerDef` const nothing enqueues (no `new_job`, no `CronEntry`, no other mention outside its definition, `Worker::def` and re-exports) fails unless it carries `.not_enqueued("<what is missing>")`; a `verified` `job:<name>` entry for such a worker fails.
- A production `impl` of a hook trait (a trait in `crates/features/<slice>/src/hooks.rs`) that keeps one of the trait's default method bodies fails unless `parity/wiring.toml` lists `"<Trait>::<method> for <Impl>"` under `[hook_defaults]` with a reason.

Each allowance fails once it is stale (the setting is read, the worker enqueued, the method implemented), so remove it with the fix. At runtime, `crates/server/tests/wiring.rs` boots the server and fails when a slice looks up a hook (`services.get::<dyn Trait>()`) that no feature provides, unless the test lists it in `OPTIONAL` (absent by configuration, or a test seam) or `NOT_PROVIDED` (a known gap) with a reason.

## Parity evidence

A ledger entry marked `verified` lists evidence tests, and `parity check --junit <file>` (repeatable; reports are merged, worst outcome wins) requires each to have passed. An evidence string is `<classname>::<name>` exactly as the JUnit reporter writes it:

- Rust (nextest): `mydia-indexers::integration::api::lists_indexers` (binary id, then test path): an integration test's binary id is `<package>::integration` and its path starts with its file's module (`api` for `tests/api.rs`); a unit test's binary id is the package alone (`mydia-plugins::jobs::tests::worker_defs_and_cron_match_elixir`).
- Playwright e2e (`web/test-results/junit.xml`): `<spec file>::<test title>`, e.g. `smoke.spec.ts::app_loads_and_reports_health`. Titles are snake_case and unique per spec file. Spec files in subfolders of `web/e2e/` would appear with their relative path as classname. Playwright projects (`setup`, which creates the first admin, `seed`, which loads `e2e/fixtures/library.sql`, then `app`, signed in as the admin via `e2e/.auth/admin.json`) do not change the format: the project name only appears as the suite's `hostname`, so a spec must run in one project only.

CI runs `check` with one `--junit` per test shard and one for the e2e. Locally: `cargo run -p mydia-parity -- check --junit target/nextest/ci/junit.xml --junit web/test-results/junit.xml` after `cargo nextest run --workspace --profile ci` and `pnpm -C web e2e`.

An entry is `verified` when its surface works as in Elixir apart from parts owned by slices of later phases, which its `notes` name with their phase; deliberate deviations are named in `notes` too. A surface missing anything inside its own phase's scope stays `ported`, with `notes` listing what is missing.

## Differential replay

`scripts/replay.sh <elixir-db-copy> <port-left> <port-right>` runs Elixir mydia and `mydia serve` on two copies of one database (a SQLite file or a `postgres://` URL) and replays `parity/replay/v1.toml` against both with `parity replay`; `scripts/replay.sh --init <dest>` builds a seeded install to replay against. `scripts/replay.sh --requests parity/replay/player.toml ...` replays the player API (GraphQL `document` + `variables` + `operation`, per-request `headers`, `compare_headers`/`ignore_body` for streaming routes); it turns the player on for Elixir, which answers 404 otherwise. The script header lists its environment (`MYDIA_ELIXIR`, `MYDIA_ELIXIR_PATH`, `MYDIA_REPLAY_PG_CONTAINER`, ...). Every `ignore` or `sort_arrays_by` in a request file names the deviation it covers.

The metadata relay has its own: `devenv shell -- scripts/relay-replay.sh <mydia-repo>` runs the Elixir relay (a throwaway worktree at `parity/relay/COMMIT` with `parity/relay/replay.patch`) and `mydia-relay` against the fake upstream `parity relay-upstream` (hand-built answers in `parity/relay/upstream/`), replays `parity/replay/relay.toml` (raw bodies in `parity/relay/requests/`, Ed25519 test keys in `parity/relay/keys/`), then compares the two data directories and the upstream counts with `parity relay-state` (rules in `parity/relay/state.toml`). Request files can also `unfill` a captured per-side value, `sort_lines` of a text body and `ignore_headers`; `state.toml` can `exclude_rows`, each with a reason.

The release parser has its own: `scripts/release-parser-diff.sh <mydia-repo>` seeds a throwaway Elixir library (`parity/elixir/replay-seed.exs init`: two movies and a show with episodes), builds one input list from release-style names of the seeded items plus the harvested Sonarr/Radarr/bitmagnet corpus (`crates/shared/mydia_release_parser/tests/fixtures`), parses it with Elixir (`parity/elixir/release-parser-dump.exs`) and Rust (`parity release-parse`), and compares the normalized dumps with `parity release-diff`. Every difference must be listed in `parity/release-parser/exceptions.toml` with a reason; an exception matching no difference fails. It is local/manual like the relay replay.

## Git

The pre-commit hooks (`devenv.nix`, `git-hooks.hooks`) run in the devenv shell: commit with direnv loaded or through `devenv shell -- git commit ...`. devenv installs them on shell entry and generates `.pre-commit-config.yaml` (git-ignored).

**No AI attribution.** Commits, pull requests and GitHub comments carry no `Co-Authored-By` trailer, session link or "Generated by" footer for an AI tool (`attribution` in `.claude/settings.json` turns off Claude Code's own), and the commit author is the person who asked for the work, never the tool.

**Verify every commit landed with `git show --stat`.**

Two independent mechanisms cause a `git commit` to exit 0 having committed less
than you asked for.

The prek pre-commit hook stashes unstaged changes on every commit, runs the
cargo, web and dart checks, then restores. Anything left unstaged is
excluded from the commit, which still exits 0. Stage everything intended for a
commit before invoking `git commit` (`git add -A`, or name every path). A lone
` M` in `git status --porcelain` right after a commit is the tell; fix with
`git add <path> && git commit --amend --no-edit` while it is unpushed.

That stash also briefly holds `.git/index.lock`, so back-to-back `git commit`s in
a single shell command race the previous commit's still-running hook and fail with
`fatal: Unable to create '.git/index.lock': File exists`. Run each commit in its
own step. The lock is the hook's, not another session's. Only `rm -f
.git/index.lock` after confirming it is stale, and never bypass the hook with
`--no-verify`.

## Player (Flutter)

The Flutter player has additional workflow guidance in `player/CLAUDE.md`.

The Liquid Glass material (shader, glass widgets, tokens, accessibility flags and
its visual-diff lab) lives in the `getmydia/liquid_glass_lens` package.

### Player Android Builds

Android builds use the root flake's `.#android` dev shell (`nix/devShells/flake-module.nix`) which provides Flutter, Android SDK, NDK, and Rust cross-compilation toolchains.

**Commands:**

- `./dev player android build` - Build release APK
- `./dev player android run` - Build and run on connected Android device
- `./dev player android tv-run` - Android TV emulator (see `player/CLAUDE.md`)
- `./dev player android shell` - Open nix develop shell for manual commands

**Output:** `player/build/app/outputs/flutter-apk/app-release.apk`

**Requirements:** Nix must be installed on the host system (not Docker).

**What the flake provides:**
- Flutter SDK
- Android SDK with NDK 27.0.12077973
- Rust toolchain with Android targets (aarch64, armv7, x86_64, i686)
- All necessary environment variables for Rust cross-compilation

### Player macOS Builds

macOS builds use the **host** toolchain — neither devenv nor the `.#android` dev shell. Xcode and CocoaPods are Apple-licensed SDKs Nix cannot provide, and cargokit shells out to `rustup` to compile the Rust p2p core into the app bundle.

**Commands:**

- `./dev player macos run` - Debug build and run on this Mac (hot reload)
- `./dev player macos build` - Release build
- Both accept `--skip-codegen` to reuse existing build_runner output; extra args after `run` pass through to `flutter run`

**Output:** `player/build/macos/Build/Products/Release/Mydia Player.app`

**Requirements:** **Full Xcode** (Command Line Tools alone cannot build app bundles), CocoaPods (`pod`), Flutter, and rustup installed on the host. `./dev` preflights all four and prints the fix for whichever is missing.

### Player Flatpak Builds

Linux desktop packaging, native for a third reason: `flatpak-builder` drives bubblewrap and needs the host's flatpak installation, runtimes and per-user repo state, none of which devenv provides.

**Commands:**

- `./dev player flatpak build` - Build and export to the staged OSTree repo (30-90 minutes cold)
- `./dev player flatpak install` - Install `--user` from the staged repo
- `./dev player flatpak run` - Launch the installed app
- `./dev player flatpak smoke` - Xvfb smoke test, then kill the leftovers it would otherwise leave running
- `./dev player flatpak clean` - Remove `build-dir/`, `staged-repo/` and `.flatpak-builder/` (~270M)

**Requirements:** `flatpak` on the host. `flatpak-builder`, `appstreamcli` and `xvfb-run` are resolved through `nix shell` when missing, which is the normal case on NixOS.

**Two traps the wrapper exists to close:**

- `flatpak-builder` shells out to `appstreamcli` on the host during export. Without it the build dies at the very last step, *after* mpv, libplacebo, libass, Flutter and the Rust cdylib have all compiled.
- Build state (`build-dir/`, `staged-repo/`, `.flatpak-builder/`) always lands in the **main checkout**, never the current worktree, so the builder cache is shared, the `staged` remote survives a worktree deletion, and the 80M `build-dir` stays clear of the `dart-analyze` pre-commit hook, which ignores `.gitignore` and blocks every commit once it walks build output. Override with `MYDIA_FLATPAK_BUILD_DIR`, `MYDIA_FLATPAK_STATE_DIR`, `MYDIA_FLATPAK_REPO`.

## Specs and plans

Specs and plans live on Board (https://board.mydia.dev), project NEXT for the Rust server and MYD for everything else, never in the repo. The pre-commit hook rejects `design/` (except `design/brand/`) and the planning folders under `docs/`. Board is public, so a link is fine in a PR body; code, comments and docs still state the reasoning inline.

## Where the deeper notes live

| Doc | Covers |
| --- | --- |
| `crates/**/AGENTS.md` | each slice and kernel crate: what it owns, its deviations, its tests |
| `plugins/README.md` | plugin guests, the SDK, the host-vs-plugin ownership rule |
| `nix/ci/README.md`, `.github/ci.md`, `.github/ci-flakes.md` | CI mechanics, releases, the flake catalogue |
| `player/docs/`, `player/lib/core/sources/README.md`, `player/lib/core/backup/README.md` | the player |
| `web/visual/README.md` | UI comparison against the Elixir server |
| `web/i18n/README.md` | translating the web UI |

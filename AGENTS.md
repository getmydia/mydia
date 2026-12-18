# AGENTS.md

mydia-rs is a Rust port of the Elixir [mydia](../mydia) media server: one binary (`mydia`), a SeaORM data layer that runs on SQLite or Postgres against the same schema Elixir uses, a REST/OpenAPI API for a TypeScript SPA, and a player GraphQL API. See the [design spec](docs/superpowers/specs/2026-12-14-mydia-rs-port-design.md) for goals, decisions and phases.

## Directory map

```
crates/
  kernel/      core, db, jobs, events, http, config, media, net (shared infrastructure)
  features/    one crate per feature slice
  shared/      crates copied from mydia/native
  server/      the binary: registers features, embeds the SPA, CLI
  relay/       mydia-relay, the Rust metadata relay (its own binary and image; see crates/relay/AGENTS.md)
web/           TypeScript SPA (src/features/<feature> mirrors crates/features)
parity/        inventory generator, reports
Dockerfile.relay  the relay image (released by relay-v* tags, docs/relay/cutover.md)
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

## Media (`crates/kernel/media`)

`mydia-media` finds `ffmpeg` and `ffprobe` on `PATH` (`Tools::from_env`) and owns every child process through `ManagedChild`: `kill_on_drop(true)`, stdin null, stderr drained into a 5-line tail, and `Drop` kills it, so no ffmpeg outlives the request or session that started it. Spawn ffmpeg only through `Tools::spawn`. `probe`/`keyframe_before` wrap ffprobe, `range::respond` serves a local file with single-range 200/206/416/404 semantics like Elixir's `RangeHelper`, and `mime::for_path` is its extension map. Tests that need ffmpeg use the `test-support` feature (`synth::video`, `require_ffmpeg()`): they return early when ffmpeg is absent, unless `MYDIA_REQUIRE_FFMPEG=1` (set in CI and expected in the dev shell), which makes absence a panic.

## Net (`crates/kernel/net`)

`mydia-net` is the one outbound HTTP client (`reqwest`, rustls with the ring provider). `Client::new(&Config)` follows `Mydia.Net`'s proxy rule for the `other` egress category; `Client::for_category(Egress::Indexers|Metadata|Other, &Config)` selects a category, each with its own `proxy.indexers`/`proxy.metadata`/`proxy.other` switch (default on): `proxy.url` (`MYDIA_PROXY_URL`, else `HTTPS_PROXY`/`HTTP_PROXY`), `proxy.bypass` (`MYDIA_PROXY_BYPASS`, else `NO_PROXY`, curl semantics); loopback, private IPs, single-label names and `localhost` always go direct, and `proxy.target = vpn` refuses (no VPN yet) instead of going direct. `Client::direct()` is Elixir's never-proxied `:direct` category. Methods take a timeout: `get_json`, `get_text`, `post_json` (any status is an answer), `delete`, and `raw(RawRequest)` (any method, query, headers; returns status, lowercased headers and the body bytes). Every request carries `mydia/<BUILD_VERSION>`. The process environment's proxy variables are read only through the `Config`, never by reqwest itself.

## Kernel HTTP (`crates/kernel/http`)

- Auth extractors (`mydia_http::auth`): `MaybeUser`, `CurrentUser` (401 when anonymous), `AtLeast<R>` with the aliases `EditorUser` (user or admin) and `AdminUser` (403 when below). They resolve the caller once per request through the `Authenticator` that `accounts` provides: `Authorization: Bearer`, then the `mydia_session` cookie, then the API key (`x-api-key`, then `?api_key=`); only the winning credential is checked, and an invalid cookie or bearer is a 401, never anonymous (a bad bearer never falls back to the cookie). The bearer wins so that the `/player` web player, which sends its session JWT as a bearer while the browser adds the cookie, is bearer-authenticated and CSRF-exempt. Rejections use Elixir's `{"error", "message"}` bodies. `AuthFailure::Internal` renders a 500 in the `ApiError` shape: a database error while resolving a cookie, bearer, API key or calendar feed token is logged and returns it (Elixir raises), never anonymous. A handler that changes state for a signed-in user must take one of these extractors.
- Media tokens (`mydia_http::media_auth`): `StreamUser` (stream, HLS, subtitle routes) and `DownloadUser` (the offline-download file) are `MediaUser<P>` and the only extractors that accept a paired device's media token. Regular credentials win; otherwise the token is a Bearer that failed as an access token, then `?token=`; media-token requests are CSRF-exempt. `Authenticator::media_token` (accounts) checks it, with remote access and device state from the `mydia_accounts::hooks::DeviceDirectory` hook (remote_access). Failures are `MediaAuthFailure` with `MediaAuth`'s bodies. `Principal::device_id` is the paired device (access token `device_id` claim or media token `sub`).
- CSRF: a cookie-authenticated request with a method other than GET, HEAD or OPTIONS needs `x-mydia-csrf: 1` (`CSRF_HEADER`), checked in the extractors; otherwise 403 `Missing CSRF header`. Bearer and API-key requests are exempt; the generated SPA client always sends it. Form routes outside `/api` (`POST /auth/local/login`, `POST /auth/login/totp`) take no auth extractor and use a login-CSRF guard on `Sec-Fetch-Site`/`Origin`/`Referer` instead.
- Stream links (`GET /stream/{token}/{filename}`) authenticate by their signed token alone; the route reloads the token's user with `Authenticator::stream_link(user_id)` (`AuthMethod::StreamLink`) on every request.
- Origins: `public_origin(&ServerConfig)` for links the server hands out (feed URLs); `request_origin(uri, headers)` for links that must work for whoever asked (as Elixir after `Plug.RewriteOn`); `ClientIp` is the socket peer (no `X-Forwarded-For`).
- Services and hooks: `Feature::provide` registers trait objects in `Services` (`services.insert::<dyn Trait>(Arc)`), and handlers look them up from `AppState.services`. A slice that must call "up" the dependency graph does it through a trait defined by the lower slice or the kernel: `mydia_http::auth::Authenticator` (accounts), `mydia_library::hooks::DownloadActivity` (downloads, for the listing's Downloading status), and the player GraphQL's `WatchState`/`MediaPreferences` (streaming), `SubtitleTracks` (subtitles), `FavoriteState`/`SearchExtras`/`SectionExclusions` (collections) and `LibraryPathDirectory` (settings) and `CuratedLists` (metadata, for `trendingInLibrary`). Kernel hooks that `accounts` implements: `Authenticator` (including `media_token` and `stream_link`) and `SessionProfiles` (`profile`, `issue_session_token`, for the `/player` shell); `remote_access` implements `accounts`' `DeviceDirectory` and `system`'s `InstanceIdentity`. Phase 2 added these edges (all acyclic): `streaming`, `subtitles`, `collections` and `remote_access` depend on `library` (visibility, playable files, artwork); `streaming` on `subtitles` (session VTT and bitmap tracks; `subtitles` never depends on `streaming`); `remote_access` on `streaming`, `accounts`, `settings` and `system`. Phase 3: `collections` on `streaming`, `downloads`, `accounts` and `system` (Smart Space's inputs, through their public APIs).
- Events and SSE: slices publish typed events on `EventBus` (`Event::TOPIC`, `Event::audience()`); `GET /api/v1/events?topics=a,b` streams them as Server-Sent Events to signed-in users the audience admits (`Everyone`, `MinRole`, `UserOrMinRole`, `Nobody`), with a resync event after lag. Topics so far: `accounts.restrictions_changed` (`mydia_events::access::RestrictionsChanged`, in the kernel so lower slices such as streaming can react), `library.item_updated`, `library.scan_started`/`scan_completed`/`scan_failed` (admins), `settings.config_reloaded`, `settings.library_paths_changed`, `activity.created`, `streaming.session_started`/`session_updated`/`session_ended` (admins), `remote_access.claim_consumed` (the user and admins), `jobs.started`/`jobs.finished` (admins), `download.started`/`download.updated`/`download.completed`/`download.failed`/`download.imported` (everyone signed in; downloads publish their lifecycle on the bus as well as the `activity.record` ledger); `activity.record` is `Nobody`. The SPA refreshes queries with `registerEventInvalidations(topic, queryKeys)`.

## Jobs (`crates/kernel/jobs`)

`mydia-jobs` replaces Oban in-house on the `oban_jobs` table (decision record `docs/decisions/0001-jobs.md`; details in `crates/kernel/jobs/AGENTS.md`). To add a worker in a slice:

- Declare `pub const MY_WORKER: WorkerDef = WorkerDef::new("Mydia.Jobs.MyWorker").queue("media").max_attempts(3).unique(Unique::new().keys(&["id"]));`, using the Elixir module name and its `use Oban.Worker` options. The queue must be one of `mydia_jobs::QUEUES` (Elixir's 16).
- Implement `Worker` with `#[mydia_jobs::async_trait]`: `fn def(&self) -> &WorkerDef` and `async fn perform(&self, job: &Job) -> Outcome` (`Ok`, `Error(reason)`, `Snooze(secs)`, `Cancel(reason)`, `Discard(reason)`; a `Result<(), E: Display>` converts). Override `backoff` for a custom `backoff/1`.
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

`scripts/ui-parity.sh` compares the SPA against the Elixir LiveView UI at the commit in `crates/kernel/db/baseline/BASELINE.toml` (screen-by-screen screenshots, text/controls model, interactive states). It seeds through `scripts/ui-seed.exs`, caches Elixir baselines under `~/.cache/mydia-rs-ui`, and writes per-run artifacts under `web/visual/out/`. `--live` compares both apps directly and refreshes baselines; without it the cached Elixir baselines are used. The screen catalog and its coverage guard live in `web/visual/` (see `web/visual/README.md`); the curated gap register is `docs/plan/ui-parity-gaps.md`. The differential run needs the Elixir checkout and is local/manual like `scripts/relay-replay.sh`; the catalog coverage test runs in `pnpm -C web test`.

## Tests

```
cargo nextest run --workspace                      # all tests
cargo nextest run -p mydia-core                    # one crate
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

Test and run switches for the player (Phase 2):

- `MYDIA_REQUIRE_FFMPEG=1` makes missing ffmpeg a failure instead of a skip (CI and the dev shell set it); run the full suite with it.
- The relay's Redis tests each start their own `redis-server` (on `PATH` in the dev shell) and skip without one; `MYDIA_REQUIRE_REDIS=1` (CI) makes its absence a failure.
- `MYDIA_TEST_P2P=1` enables `tests/p2p.rs::two_hosts_end_to_end_graphql` in `mydia-remote-access` (two real iroh hosts on loopback, no relay). Otherwise no test starts an iroh host or touches the network, and server tests set `ENABLE_REMOTE_ACCESS=false`.
- `ENABLE_PLAYER` (default on; `false` or `0` turns off `/player`, `/api/graphql`, the stream, HLS, playback and download routes, thumbnails and `/api/player/v1`, answering 404) and `ENABLE_REMOTE_ACCESS` (default on, and only while the player is on). `MYDIA_PLAYER_WEB_DIR` is the Flutter web build `/player` serves (none: 404; the server ships no build). `P2P_KEYPAIR_PATH` (else `$MYDIA_DATA_DIR/p2p_keypair.bin`) is the p2p identity: reuse an Elixir install's file to keep its node id.
- `scripts/replay.sh --requests parity/replay/player.toml` replays the player GraphQL and routes against Elixir (see "Differential replay").

Database tests run on SQLite always, and on Postgres when `MYDIA_TEST_POSTGRES_URL` is set and a server answers there. The dev shell sets it to the worktree's own server, which runs under `devenv up` (below); start it with `devenv up -d postgres` before running database tests. CI starts it and sets `MYDIA_REQUIRE_POSTGRES=1`, which makes a missing URL or server a failure.

## Dev environment (devenv)

`devenv.nix` (with `devenv.yaml` and `devenv.lock`) defines the dev environment (Linux only): the toolchain from `rust-toolchain.toml`, nextest, mold, kache, Node 24, pnpm, Postgres 17, `redis-server`, ffmpeg and Playwright's Chromium. Enter it with `direnv allow` (`.envrc`) or `devenv shell`; without either, run commands as `devenv shell -- <command>`. Entering it starts nothing. `devenv up` starts everything: this worktree's Postgres, `mydia serve` (`processes.mydia`, on `PORT`) and Vite (`processes.vite`, on `VITE_PORT`, after `pnpm -C web install`); `devenv up -d postgres` starts only the database, `devenv processes down` stops them all. CI runs every job in the same shell. Claude Code sessions load it through the SessionStart hook in `.claude/settings.json` (`scripts/agent-env`, which caches each worktree's exports in `.devenv/agent-exports.sh` through `scripts/devenv-exports`); a command run in a different worktree from the one the session started in gets that worktree's environment. The SessionEnd hook (`.claude/hooks/stop-worktree-devenv.sh`) stops what `devenv up` started in a `.claude/worktrees/` checkout.

Each git worktree is its own devenv project, with its state under `.devenv/` (gitignored):

- **Ports.** `PORT` (used by `mydia serve`) is `20000 + (first 8 hex digits of sha256(worktree path) mod 400) * 10`, computed in `devenv.nix`. `VITE_PORT` (used by `pnpm -C web dev`, which proxies `/api` to `PORT`) is `PORT + 1`, and `MYDIA_PG_PORT` is `PORT + 2`. `devenv.yaml` sets `strict_ports`, so a port another program holds is an error, never a silently different port.
- **Postgres.** Each worktree has its own server, run by `devenv up` (data in `.devenv/state/postgres`, listening on `127.0.0.1:$MYDIA_PG_PORT`, trust auth on loopback, `fsync=off` because its data is disposable: delete that directory to start over). `MYDIA_TEST_POSTGRES_URL` (`postgres://postgres@127.0.0.1:$MYDIA_PG_PORT/postgres`) is always set; database tests skip Postgres while nothing answers there. Bare `psql` opens the `mydia_dev` database. `processes.mydia` runs `mydia serve` on SQLite in `.devenv/state/mydia_dev.db`, or with `DATABASE_TYPE=postgres` on the `mydia_dev` database. Entering the shell stops a server the old `scripts/dev-pg` left running on the same port (`.dev/pg`; delete `.dev/` afterwards); until then `devenv up` reports that port in use. `processes.mydia` generates its `SECRET_KEY_BASE` and `GUARDIAN_SECRET_KEY` once per worktree (`.devenv/state/mydia-secrets`) unless the environment sets them.
- **target/.** Every worktree builds into its own `target/`, so no build waits for another worktree's cargo lock and deleting a worktree frees its build. On first shell entry a linked worktree without `target/` gets a copy of the main checkout's `target/debug` (`scripts/seed-target`, the devenv task `mydia:seed-target`): `cp --reflink=auto` under cargo's lock, so on btrfs or XFS it is instant and shares disk blocks until a crate is rebuilt, and the first build compiles only what differs between the checkouts. Cargo never deletes old artifacts, so a long-lived `target/` (the main checkout's above all) grows with every dependency, feature and flag change: `cargo clean` it now and then.
- **kache.** Outside CI the shell sets `RUSTC_WRAPPER` to kache (`pkgs.kache`) and puts its shims (`pkgs.kache.shims`: `cargo`, `cc`, `rustdoc`, ...) first on `PATH`, so compiler outputs are cached in `~/.cache/kache` and shared by every worktree and checkout; kache's Cargo shim also seeds a new `target/` from units another checkout built. `kache stats --last-build` and `kache explain` inspect a build, `kache clean --stale 14d` frees old targets, `kache daemon stop` stops the background daemon, and `KACHE_DISABLED=1` bypasses kache for one command. The first edit to a crate in a restored target rebuilds it and its dependents incrementally (not from cache) until incremental state exists. In CI the shell leaves kache out (`CI` is set) and `kunobi-ninja/kache-action@v1` installs it, sets `RUSTC_WRAPPER` and persists the store through the GitHub Actions cache in every cargo job except `dev-env`.
- **Overrides.** `devenv.local.nix` (gitignored) is merged into `devenv.nix`, for example `{ env.PORT = "31330"; }` when two worktrees land on the same slot; the other ports follow `PORT`.

Dev builds keep only line tables (`[profile.dev]` in `Cargo.toml`); set `CARGO_PROFILE_DEV_DEBUG=true` for full debug info. The dev environment's tests are `devenv shell -- scripts/test-dev-env.sh [case...]`.

## SPA (`web/`)

React + TypeScript (Vite), TanStack Router and Query, Tailwind 4 + daisyUI 5. `pnpm -C web build` writes `web/dist`, which the `mydia` binary embeds; debug builds fall back to a placeholder, release builds require the real dist.

- Feature folders mirror slices: `web/src/features/<slice>/` with its pages, tests and a `routes.tsx` registered in `web/src/router.tsx`.
- Call the API only through the generated `api` client (`web/src/api/client.ts`, openapi-fetch) inside TanStack Query hooks. No hand-written `fetch`, no hand-written response types.
- After changing a Rust handler or its OpenAPI schema, run `pnpm -C web gen:api` and commit `web/src/api/schema.d.ts` (CI fails if it is stale).
- Translations: `t()`/`nt()`/`useT()` from `web/src/i18n` take the English Elixir msgid. Regenerate `web/src/i18n/locales/*.json` with `pnpm -C web i18n:import <path-to-mydia> <commit>` (or `node scripts/import-gettext.mjs <repo> <commit>`) and commit the JSON.
  Entries with an Elixir `msgctxt` are stored under `<msgctxt>\u0004<msgid>`; SPA pages must call `pt(context, msgid)` / `npt(context, singular, plural, n)` with that exact msgctxt for those msgids (plain `t` returns the context-free entry or the msgid). On a default.po/errors.po key conflict the importer keeps default.po and warns. Locale resolution matches a bare language tag (`pt`, `pt-PT`) to the first supported locale of that language (`pt_BR`).
- Shell and auth (`web/src/app`): pages needing a signed-in user are children of the `authed` layout route in `router.tsx` (guarded by `requireAuth()`); `/admin/*` routes add `beforeLoad: requireAuth("admin")`. Use `useMe()` for the user (`signedIn()` drops every cached query but `bootstrap`, so a new sign-in never shows the last user's data), `RequireRole` to hide UI by role, `registerEventInvalidations(topic, queryKeys)` to refresh queries on live events, `useEventPayload(topic, fn)` to act on a live event's payload (e.g. the activity feed's live insert), and `posterUrl`/`backdropUrl`/`stillUrl`/`profileUrl` (`app/media.ts`) for images. Component tests render the whole app with `renderApp(path)` and stub the API with `stubApi({...})` from `web/src/test/app.tsx`.
- Checks: `pnpm -C web test` (Vitest), `pnpm -C web build`, `pnpm -C web e2e` (Playwright; starts `mydia` on a temp SQLite DB and serves the built dist, so build first). The dev shell provides Chromium. `@playwright/test` is pinned to nixpkgs' Playwright, so bump both together: the shell warns when they differ. `MYDIA_E2E_CHROMIUM` still overrides the browser.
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

- Rust (nextest): `mydia-indexers::api::lists_indexers` (binary id, then test path).
- Playwright e2e (`web/test-results/junit.xml`): `<spec file>::<test title>`, e.g. `smoke.spec.ts::app_loads_and_reports_health`. Titles are snake_case and unique per spec file. Spec files in subfolders of `web/e2e/` would appear with their relative path as classname. Playwright projects (`setup`, which creates the first admin, `seed`, which loads `e2e/fixtures/library.sql`, then `app`, signed in as the admin via `e2e/.auth/admin.json`) do not change the format: the project name only appears as the suite's `hostname`, so a spec must run in one project only.

CI runs `check --junit junit.xml --junit e2e/junit.xml`. Locally: `cargo run -p mydia-parity -- check --junit target/nextest/ci/junit.xml --junit web/test-results/junit.xml` after `cargo nextest run --workspace --profile ci` and `pnpm -C web e2e`.

An entry is `verified` when its surface works as in Elixir apart from parts owned by slices of later phases, which its `notes` name with their phase; deliberate deviations are named in `notes` too. A surface missing anything inside its own phase's scope stays `ported`, with `notes` listing what is missing.

## Differential replay

`scripts/replay.sh <elixir-db-copy> <port-left> <port-right>` runs Elixir mydia and `mydia serve` on two copies of one database (a SQLite file or a `postgres://` URL) and replays `parity/replay/v1.toml` against both with `parity replay`; `scripts/replay.sh --init <dest>` builds a seeded install to replay against. `scripts/replay.sh --requests parity/replay/player.toml ...` replays the player API (GraphQL `document` + `variables` + `operation`, per-request `headers`, `compare_headers`/`ignore_body` for streaming routes); it turns the player on for Elixir, which answers 404 otherwise. The script header lists its environment (`MYDIA_ELIXIR`, `MYDIA_ELIXIR_PATH`, `MYDIA_REPLAY_PG_CONTAINER`, ...). Every `ignore` or `sort_arrays_by` in a request file names the deviation it covers.

The metadata relay has its own: `devenv shell -- scripts/relay-replay.sh <mydia-repo>` runs the Elixir relay (a throwaway worktree at `parity/relay/COMMIT` with `parity/relay/replay.patch`) and `mydia-relay` against the fake upstream `parity relay-upstream` (hand-built answers in `parity/relay/upstream/`), replays `parity/replay/relay.toml` (raw bodies in `parity/relay/requests/`, Ed25519 test keys in `parity/relay/keys/`), then compares the two data directories and the upstream counts with `parity relay-state` (rules in `parity/relay/state.toml`). Request files can also `unfill` a captured per-side value, `sort_lines` of a text body and `ignore_headers`; `state.toml` can `exclude_rows`, each with a reason.

# Phase 2: Player-Ready — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The unchanged Flutter player (native and web) works against mydia-rs, over HTTP and over p2p. The player GraphQL schema equals Elixir's SDL, and the player GraphQL fields and player routes are `verified`.

**Architecture:** Phase 2 adds two kernel crates. `mydia-media` wraps ffmpeg/ffprobe processes, HTTP byte ranges and test-media synthesis. `mydia-graphql` holds the player GraphQL conventions: context, Absinthe-compatible errors, node IDs, cursors, scalars, the SDL canonicalizer and an executor hook. The server binary assembles one async-graphql schema from each slice's `Query`/`Mutation` objects and serves it at `/api/graphql`. `streaming` ports direct play, remux, HLS sessions, candidates, playback progress, offline downloads, trickplay files, `/player` and the admin dashboard. `subtitles` ports track listing and delivery. `remote_access` runs the iroh host from `mydia_p2p_core` and serves pairing, devices, and GraphQL and HLS over p2p. Wherever a library-owned GraphQL type shows data from another slice, the library calls a hook trait that the other slice registers in `Services`, as `DownloadActivity` does in Phase 1. The library never depends on those slices.

**Tech Stack:** As Phase 1, plus `async-graphql` 7 and `async-graphql-axum` 7, `async-graphql-parser` 7 (SDL canonicalizer), `tokio` `process`/`fs`/`io-util` features, `tokio-util` (`io`), `reqwest` (rustls) for `mydia-net`, `serde_cbor` 0.11 and `iroh` (versions pinned by `crates/shared/mydia_p2p_core`), and `qrcode-generator` or `qrcode` (npm, SPA). The dev shell adds `ffmpeg-headless`, which brings ffprobe. SPA: `hls.js`.

**Spec:** `docs/superpowers/specs/2026-12-14-mydia-rs-port-design.md` (§5.3, §5.5, §8, §9 Phase 2). Roadmap: `docs/plan/roadmap.md`, Phase 2. Builds on `docs/superpowers/plans/2026-12-15-phase-1-web-ui.md` (branch `phase-1-web-ui`), which must be merged first. Elixir source of truth: `../mydia` at `870a9ecb0`. Elixir paths below are relative to `../mydia`. Prior art to adapt: `../mydia/server` (the old player-only Rust server), cited as `server/...`.

## Global Constraints

- Everything in the Phase 0 and Phase 1 Global Constraints still holds: toolchain, Elixir on-disk encodings, no backend SQL outside `mydia-db`, both backends in every DB test, credential formats, the Elixir 401/403/429 JSON bodies, CSRF, the `utoipa` + `gen:api` rule, and the parity evidence rule.
- Slice dependency direction (Cargo, no cycles):
  - `accounts → settings → library`
  - `downloads → library`
  - `subtitles → library`
  - `streaming → subtitles`, `streaming → library`
  - `collections → library`
  - `remote_access → accounts, settings, streaming, system`
  - `system` depends on no slice.
- Hooks (traits looked up in `Services`; a missing hook degrades as stated in the defining task):
  - defined by `library`: `WatchState` and `MediaPreferences` (implemented by `streaming`), `SubtitleTracks` (`subtitles`), `FavoriteState` (`collections`);
  - defined by `accounts`: `DeviceDirectory` (implemented by `remote_access`);
  - defined by `system`: `InstanceIdentity` (implemented by `remote_access`);
  - defined by `mydia-graphql`: `GraphqlExecutor` (implemented by the server).
- GraphQL wire compatibility (the player depends on each item):
  - Root types are named `RootQueryType` and `RootMutationType`. There is no subscription root.
  - Error shape: `{"data":{...},"errors":[{"message","locations","path"}]}`. Extra keys from Elixir `{:error, message:, details:}` sit at the top level of the error object, not under `extensions`.
  - Validation messages are rewritten to Absinthe's text:
    - unknown field: `Cannot query field "<f>" on type "<T>".`
    - unknown argument: `Unknown argument "<a>" on field "<f>" of type "<T>".`
    - complexity: `Operation <name> is too complex: complexity is <n> and maximum is 200` (copy the exact text from `deps/absinthe/lib/absinthe/phase/document/complexity/result.ex:64`).
  - Unauthenticated access to a non-public field fails with the message `Authentication required`. A resolver that refuses access returns the message `unauthorized`.
  - Public root fields: `login`, `verifyTotp`, `refreshMediaToken`, `refreshAccessToken`, `serverCompatibility`, and introspection. Every other root field requires a user.
  - Over HTTP, an invalid or expired Bearer token is an HTTP 401 with the Elixir body before any GraphQL runs. A media token never authenticates GraphQL.
  - Complexity limit 200 over HTTP, counted like Absinthe: 1 per field plus its children, with no list multiplier. There is no limit over p2p. No depth limit. Introspection is public. GraphiQL at `/api/graphiql` in debug builds only.
  - Node IDs are plain text: `movie:<id>`, `show:<id>`, `episode:<id>`, `library:<id>`, `season:<show_id>:<n>`. Only `Season.id` and `node(id:)` use them; every other `id` field is the raw database id. A bad prefix fails with `Invalid node ID`.
  - Cursors are `base64("cursor:<offset>")`, standard base64 with padding. `after` starts at the decoded offset + 1, and an undecodable cursor starts at 1. Edge cursors encode the index within the page; `pageInfo.startCursor`/`endCursor` encode absolute offsets (`browse_resolver.ex:98-229`). Pagination is in memory, and `totalCount` is the unpaginated size.
  - Scalars: only `DateTime` (ISO 8601 UTC with `Z`; fraction digits as Elixir's column type has them: `utc_datetime` none, `utc_datetime_usec` six) and `Date`.
  - Default `first` values are copied from the Elixir resolvers. Clamps exist only on `search` (1..100) and `trendingInLibrary` (1..50).
- Media tokens: HS512 Guardian JWTs signed with the same secret as access tokens. Claims: `typ = "media_access"`, `sub` = the device id, `user_id`, `permissions` (default `["stream","download","thumbnails"]`), TTL 24 h. They are read from `Authorization: Bearer`, then `?token=`, on stream, HLS and subtitle routes (permission `stream`) and on `GET /api/v1/download/job/:job_id/file` (permission `download`) only. Copy the rejections from `lib/mydia_web/plugs/media_auth.ex`:
  - 403 when remote access is disabled;
  - 403 `Insufficient permissions`;
  - 403 `Device access revoked` for a revoked or deleted device;
  - 401 for an invalid or expired token.
- `serverCompatibility.version` is the compile-time env `BUILD_VERSION`, or `"0.0.0-dev"` when unset, plus `*<first 7 of BUILD_COMMIT>` when that is set (`lib/mydia/system.ex:15-48`). Never `CARGO_PKG_VERSION`: the player shows an undismissable banner below 0.15.0 and treats `0.0.0` as unknown. `minPlayerVersion` and `recommendedPlayerVersion` are `"0.9.0"`.
- ffmpeg and ffprobe are found on `PATH`, as Elixir's HLS transcoder and remuxer do. Every child process is spawned with `kill_on_drop(true)` and is owned by a value whose `Drop` kills it. No child may outlive the request or session that started it.
- Temp locations: HLS sessions in `std::env::temp_dir()/mydia-hls/<session_id>`; offline downloads in `std::env::temp_dir()/mydia/transcodes/<job_id>.mp4`; subtitle cache in `std::env::temp_dir()/mydia-subtitles/<media_file_id>/`. Trickplay and artwork files are read from the generated-media base, resolved as `lib/mydia/generated_media.ex` resolves it.
- p2p identity is preserved. The iroh secret key is read from `P2P_KEYPAIR_PATH`, else `$MYDIA_DATA_DIR/p2p_keypair.bin`, else `priv/data/p2p_keypair.bin` (`config/runtime.exs:493-524`). The file holds the raw 32 bytes and is created only when absent. Paired players store the node address, so the same file must give the same node id. ALPN is `/mydia/1.0.0`.
- `ENABLE_PLAYER=false` turns off every player surface: `/player`, `/api/graphql`, `/api/v1/stream|hls|playback|download|media/:id/thumbnails*` and `/api/player/v1/*` answer 404, with the Elixir JSON body for `/api` paths (`plugs/require_player.ex`).
- New tables: none. Every table used here is in the baseline and already has an entity (Phase 0).

## Scope decisions (recorded in Task 28)

- **The whole player GraphQL schema ships in Phase 2,** including the fields owned by `library`, `accounts`, `collections` and `system`. The player calls them, and the SDL gate compares whole schemas.
- `collections` ships favorites, `toggleFavorite`, `collections` and `collection`, and `collectionItems` for manual collections. `collectionItems` on a smart collection fails with `Smart collections are not available yet`; the field stays `wip` and is finished in Phase 3.
- `subtitleSearch` returns `{results: [], providers: []}` and `downloadSubtitle` fails with `Subtitle providers are not available yet`. Both stay `wip` and are finished in Phase 3 with providers.
- `trendingInLibrary` needs the metadata relay's curated lists. Until Phase 3 it fails with Elixir's own failure text, `Trending is unavailable right now`, and stays `wip`.
- `job:Mydia.Jobs.ThumbnailGeneration` is not ported. Nothing in Elixir enqueues it (only tests do). The thumbnail routes serve files that already exist. The job moves to Phase 3 with the jobs kernel. No Phase 2 surface needs the jobs kernel.
- Files on S3 storage backends answer 404 `{"error":"Media file not available"}` until storage backends land (Phase 3). Local files are complete.
- Deliberate fix: embedded subtitles are extracted to VTT with `-f webvtt`. Elixir's `extractor.ex:253` passes `vtt` and fails.
- Deliberate fix: an invalid cursor of the form `cursor:<non-integer>` starts at offset 1 instead of raising.
- `/admin/dashboard` (moved here from Phase 1) is ported with its backend in `streaming`. It reads plays-per-day from `system`.

## Review Focus

1. **The player's error matching.** An unknown field must produce `Cannot query field`; that is how the player falls back to `<Op>Legacy` documents. Auth failures must contain `Authentication required` or `unauthorized`, and a bad bearer token must be an HTTP 401; that is how the player refreshes its token. Pinned by `unknown_field_uses_absinthe_text`, `anonymous_protected_field_says_authentication_required` and `bad_bearer_is_http_401` in Task 3.
2. **A restricted user never reaches hidden media through a player surface:** GraphQL browse and search, stream, HLS, subtitle, download and thumbnail routes, stream links, or p2p requests. Pinned by the `restricted_user_*` tests in Tasks 6–10, 13, 17, 18 and 22.
3. **No orphaned ffmpeg or temp directories.** This must hold when a client disconnects mid-remux, seeks far ahead in FULL mode, abandons a session, or cancels a download, and after the server restarts. Pinned by `remux_client_disconnect_kills_ffmpeg`, `relocate_restarts_ffmpeg_once`, `idle_session_is_reaped_and_dir_removed`, `boot_cleanup_removes_stale_dirs_and_jobs` and `cancel_kills_transcode_and_deletes_output` in Tasks 12, 16 and 18.
4. **A media token is accepted only where Elixir accepts it.** It must be refused for a revoked device, when remote access is off, and when the permission is wrong, and it must never authenticate GraphQL, playback or admin routes. Pinned in Task 2.
5. **Range requests at the edges:** a suffix range larger than the file, a start past EOF, `bytes=0-0`, HEAD, a missing file on disk, and a file that changed size between probe and read. Each must give the Elixir status (206, 416 with `bytes */size`, 404), never a panic or a truncated 200. Pinned by `range_edge_cases_match_elixir` in Task 1 and `missing_file_on_disk_is_404` in Task 10.

---

## File Structure

```
crates/kernel/media/        mydia-media: tools.rs (ffmpeg/ffprobe lookup, Child), probe.rs, range.rs (parse + ranged response), mime.rs, synth.rs (feature test-support)
crates/kernel/graphql/      mydia-graphql: context.rs, errors.rs, node_id.rs, cursor.rs, scalars.rs, guard.rs, sdl.rs, executor.rs
crates/kernel/net/          mydia-net: client.rs (shared reqwest client, Mydia.Net proxy rules)
crates/kernel/core/src/plug_crypto.rs     Phoenix.Token sign/verify + ETF subset
crates/kernel/http/src/media_auth.rs      MediaUser extractor
crates/server/src/graphql.rs              schema assembly, /api/graphql, /api/graphiql, executor impl
parity/graphql/{schema.graphql,player/*.graphql}   contract snapshot (scripts/sync-graphql-contract.sh)
crates/features/accounts/src/{media_token.rs,hooks.rs,graphql.rs}
crates/features/system/src/{compat.rs,hooks.rs,graphql.rs,stats.rs}
crates/features/library/src/{files.rs,ranking.rs,hooks.rs (extend),graphql/{mod.rs,types.rs,browse.rs,lists.rs,search.rs}}
crates/features/collections/src/{service.rs,favorites.rs,graphql.rs,hooks_impl.rs}
crates/features/subtitles/src/{tracks.rs,format.rs,offset.rs,delivery.rs,image_track.rs,api.rs,graphql.rs,hooks_impl.rs}
crates/features/streaming/src/
  player_switch.rs player_web.rs stream_link.rs direct.rs profile.rs compat.rs candidates.rs codec_string.rs remux.rs
  hls/{plan.rs,args.rs,hwaccel.rs,tonemap.rs,audio.rs,segments.rs,session.rs,manager.rs,files.rs,api.rs}
  playback/{progress.rs,on_deck.rs,marks.rs,api.rs} prefs.rs downloads/{options.rs,manager.rs,api.rs} thumbnails.rs dashboard.rs graphql/{...} hooks_impl.rs settings.rs
crates/features/remote_access/src/
  config.rs relays.rs host.rs devices.rs claims.rs pairing.rs p2p/{handler.rs,graphql.rs,hls.rs} api.rs browser.rs graphql.rs hooks_impl.rs settings.rs
web/src/features/streaming/{PlayPage.tsx,deviceProfile.ts,AdminDashboardPage.tsx}  web/src/features/remote_access/{DevicesPage.tsx,AdminRemoteAccessPage.tsx}
web/e2e/{streaming.spec.ts,remote_access.spec.ts}
```

---

### Task 1: `mydia-media` kernel crate and ffmpeg in the dev shell

**Files:**
- Create: `crates/kernel/media/{Cargo.toml,src/lib.rs,src/tools.rs,src/probe.rs,src/range.rs,src/mime.rs,src/synth.rs}`, `crates/kernel/media/tests/{probe.rs,range.rs}`
- Modify: `Cargo.toml` (`members`, workspace deps), `flake.nix` (add `ffmpeg-headless`), `.github/workflows/ci.yml` (`MYDIA_REQUIRE_FFMPEG=1`), root `AGENTS.md` (kernel list, the ffmpeg rule)

**Interfaces:**
- Produces:
  - `Tools::from_env() -> Result<Tools, MediaError>`: finds `ffmpeg` and `ffprobe` on `PATH`. `MediaError` (thiserror, `Classify`) has variants `ToolMissing(&'static str)`, `Probe(String)`, `Io`, `Timeout`, `Failed { stderr_tail: Vec<String> }`.
  - `Tools::spawn(&self, tool: Tool, args: &[OsString]) -> Result<ManagedChild, MediaError>`. `ManagedChild` owns a `tokio::process::Child` spawned with `kill_on_drop(true)` and stdin null. It drains stderr into a 5-line ring buffer, adapted from `server/crates/streaming/src/remux.rs`. Methods: `stdout()`, `stderr_tail() -> Vec<String>`, `async wait_with_timeout(Duration)`. `Drop` calls `start_kill`.
  - `probe(&Tools, path: &Path, timeout: Duration) -> Result<Probe, MediaError>`: async port of `server/crates/library/src/ffprobe.rs`. It runs `-v quiet -print_format json -show_format -show_streams`, then parses HDR, Dolby Vision profile and bl_compat_id, resolution label, bitrate, normalized codecs and subtitle tracks.
  - `keyframe_before(&Tools, path, t: f64) -> Result<Option<f64>, MediaError>`: ffprobe `-read_intervals T%+#1`, ported from Elixir `KeyframeLocator`.
  - `range::parse(header: Option<&str>, size: u64) -> RangeSpec { Full, Partial { start, end }, Unsatisfiable }`. Single range only; `bytes=a-b`, `a-` and `-N` as in `controllers/api/range_helper.ex`; an empty header is unsatisfiable.
  - `range::respond(path: &Path, method: &Method, headers: &HeaderMap, extra: HeaderMap) -> Response`. It stats the file at request time.
    - 200 with `Accept-Ranges: bytes` and the full body.
    - 206 with `Content-Range`, `Content-Length` and `Accept-Ranges`.
    - 416 with `Content-Range: bytes */<size>` and the Elixir JSON body.
    - HEAD sends headers only.
    - A missing file is 404 `{"error":"File not found"}`.
    - The body is `ReaderStream(file.take(len))`.
  - `mime::for_path(&Path) -> &'static str`, the Elixir extension map.
  - Feature `test-support`:
    - `synth::video(dir, name, Synth { seconds, width, height, container, video: "libx264"|"libx265", audio: Some("aac"|"ac3"), subtitle_srt: Option<&str>, hdr10: bool }) -> PathBuf`, using lavfi `testsrc` + `sine`, adapted from `server/crates/server/tests/support/mod.rs:35`.
    - `require_ffmpeg() -> Option<Tools>`: returns `None` (the test returns early) when ffmpeg is absent, unless `MYDIA_REQUIRE_FFMPEG=1`, which makes absence a panic.
- [ ] **Step 1:** Add `ffmpeg-headless` to the dev shell packages and `MYDIA_REQUIRE_FFMPEG=1` to every CI job env. Re-enter the shell and confirm `ffmpeg -version` and `ffprobe -version` run.
- [ ] **Step 2:** Write failing tests:
  - `range_edge_cases_match_elixir` (table-driven over `parse`): `bytes=0-0` → Partial(0,0); `bytes=-5000` on size 100 → Partial(0,99); `bytes=200-` on size 100 → Unsatisfiable; `bytes=5-2` → Unsatisfiable; `""` → Unsatisfiable; `None` → Full; `bytes=0-1,4-5` → Unsatisfiable.
  - `respond_serves_206_and_head`: a 1000-byte file. `bytes=10-19` gives 206 with body length 10 and `Content-Range: bytes 10-19/1000`. HEAD gives 200 with `Content-Length: 1000` and an empty body.
  - `respond_416_has_size`
  - `probe_reads_codecs_resolution_and_subtitles`: synthesize a 2 s 1280x720 mkv with h264, aac and an srt track; assert `h264`, `aac`, `720p`, one subtitle track with format `srt`.
  - `child_is_killed_on_drop`: spawn `ffmpeg -re -f lavfi -i testsrc -f null -`, drop the handle, and within 2 s the pid is gone (`kill(pid, 0)` via `/proc/<pid>` absence).
- [ ] **Step 3:** Run `cargo nextest run -p mydia-media`. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run the tests and `cargo clippy -p mydia-media --all-targets -- -D warnings`. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(media): ffmpeg tools, probe, ranged file responses; ffmpeg in the dev shell"`.

### Task 2: Media tokens, devices hook and the `MediaUser` extractor

**Files:**
- Create: `crates/kernel/http/src/media_auth.rs`, `crates/features/accounts/src/{media_token.rs,hooks.rs}`
- Modify: `crates/kernel/core/src/auth.rs`, `crates/kernel/http/src/auth.rs`, `crates/features/accounts/src/authn.rs`, `scripts/gen-auth-fixtures.exs`, `crates/features/accounts/tests/fixtures/auth.json`
- Test: `crates/kernel/http/tests/media_auth.rs`, `crates/features/accounts/tests/media_token.rs`

**Interfaces:**
- Consumes: Phase 1 `Authenticator`, `jwt::Issuer::issue_typed`/`verify_typed`, `Credentials`.
- Produces:
  - `Principal` gains `device_id: Option<Uuid>`, set from the access JWT's `device_id` claim and from a media token's `sub`. `AuthMethod` gains `MediaToken`.
  - `enum MediaPermission { Stream, Download, Thumbnails }` in `mydia-core`.
  - `Authenticator` gains `async fn media_token(&self, token: &str, perm: MediaPermission) -> Result<Principal, MediaAuthFailure>`, where `MediaAuthFailure { Invalid, Expired, RemoteAccessDisabled, InsufficientPermissions, DeviceRevoked }` maps to the statuses and messages in Global Constraints.
  - `MediaUser<const P: u8>(Principal)` with aliases `StreamUser` (P=0, Stream) and `DownloadUser` (P=1, Download).
    - Regular credentials win. If they authenticate, a media token is not looked at.
    - Otherwise the token comes from a Bearer that failed as an access token, then from `?token=`.
    - Anonymous is the Elixir 401.
    - Media-token requests are CSRF-exempt.
  - `mydia_accounts::hooks::DeviceDirectory` (`#[async_trait]`, `Send + Sync`):
    - `async fn login_device(&self, user_id: Uuid, client_device_id: Option<&str>, name: Option<&str>, platform: Option<&str>) -> Result<Uuid, String>`
    - `async fn device_active(&self, device_id: Uuid) -> Result<bool, String>` (exists and `revoked_at IS NULL`)
    - `async fn verify_device_token(&self, token: &str) -> Result<Option<(Uuid, Uuid)>, String>` (device, user)
    - `async fn touch(&self, device_id: Uuid)`
    - `fn remote_access_enabled(&self) -> bool`
    - With no hook registered: login issues tokens without `device_id`, media tokens are refused as `RemoteAccessDisabled`, and device tokens never verify.
  - `Accounts::issue_media_token(device_id: Uuid, user_id: Uuid, permissions: &[&str]) -> (String, DateTime<Utc>)`. `Accounts::issue_access_token(user_id, device_id: Option<Uuid>) -> (String, DateTime<Utc>)`.
- [ ] **Step 1:** Extend `scripts/gen-auth-fixtures.exs` with an Elixir `Mydia.RemoteAccess.MediaToken` token (device `22222222-2222-4222-8222-222222222222`, user `11111111-...`, default permissions) and one with permissions `["stream"]` only. Regenerate `auth.json`.
- [ ] **Step 2:** Write failing tests:
  - accounts:
    - `verifies_elixir_media_token`
    - `rust_media_token_has_elixir_claims`: `typ`, `sub`, `user_id`, `permissions`, and `exp - iat == 86400`
  - kernel http, with a fake authenticator:
    - `media_token_via_query_on_stream_route`
    - `media_token_via_bearer_on_stream_route`
    - `access_token_wins_over_media_token`
    - `media_token_rejected_on_current_user_route`: a `CurrentUser` handler with a valid media token is 401
    - `download_permission_required_for_download_user`: 403 `Insufficient permissions`
    - `revoked_device_is_403`
    - `remote_access_off_is_403`
    - `expired_media_token_is_401`
- [ ] **Step 3:** Run `cargo nextest run -p mydia-http -p mydia-accounts`. Expected: FAIL.
- [ ] **Step 4:** Implement. `AccountsAuthenticator::media_token` loads the user named by `user_id` for role and restrictions. A deleted user is `Invalid`. The device check goes through `DeviceDirectory::device_active`, and the request touches the device.
- [ ] **Step 5:** Run. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(auth): media tokens, device directory hook, MediaUser extractor"`.

### Task 3: `mydia-graphql` kernel and `/api/graphql`

**Files:**
- Create: `crates/kernel/graphql/{Cargo.toml,src/*.rs}`, `crates/server/src/graphql.rs`, `scripts/sync-graphql-contract.sh`, `parity/graphql/schema.graphql`, `parity/graphql/player/*.graphql`
- Modify: `Cargo.toml`, `crates/server/src/lib.rs`, `crates/kernel/PARITY.toml` (notes only)
- Test: `crates/kernel/graphql/tests/{sdl.rs,cursor.rs}`, `crates/server/tests/graphql.rs`

**Interfaces:**
- Consumes: `AppState`, `MaybeUser` (Phase 1).
- Produces:
  - `GqlCtx { state: AppState, principal: Option<Principal>, source: Source, device_profile: Option<String> }`, inserted as request data.
    - `enum Source { Http { ip: IpAddr }, P2p { connection: PeerConnection } }`
    - `enum PeerConnection { Direct, Relay, Mixed, Unknown }`
    - `device_profile` is the raw `X-Mydia-Device-Profile` header value.
  - `trait CtxExt` on `async_graphql::Context`: `gql() -> &GqlCtx`, `user() -> Result<&Principal, async_graphql::Error>`. `user()` fails with `Authentication required`.
  - `RequireAuth`, an async-graphql `Guard` with the same message. It goes on every non-public root field.
  - `errors::unauthorized() -> Error` with message `unauthorized`. `errors::message_with(msg, details: serde_json::Value)` puts `details` at the top level of the error object.
  - `errors::absinthe_compat(resp: &mut async_graphql::Response, operation_name: Option<&str>)` rewrites the three validation messages in Global Constraints.
  - `node_id::{encode(NodeRef) -> String, decode(&str) -> Result<NodeRef, Error>}` with `enum NodeRef { Movie(String), Show(String), Episode(String), Library(String), Season(String, i32) }`.
  - `cursor::{encode(usize) -> String, start_offset(after: Option<&str>) -> usize}` and `paginate<T>(items: Vec<T>, first: usize, after: Option<&str>) -> Page<T> { edges: Vec<(String, T)>, page_info: PageInfoData, total_count: usize }`. `paginate` follows `browse_resolver.ex:98-229` exactly.
  - Scalars: `GqlDateTime` (GraphQL name `DateTime`; constructors `secs(DateTime<Utc>)` and `usec(DateTime<Utc>)`) and `GqlDate` (name `Date`).
  - `sdl::canonicalize(&str) -> Result<String, String>`, copied from `server/crates/api/src/sdl.rs` with its unit tests. Also `sdl::diff(ours, theirs) -> (Vec<String>, Vec<String>)` and `sdl::definitions(canon: &str, names: &[&str]) -> Vec<String>`, which returns the lines for the named types or root fields.
  - `GraphqlExecutor` (`#[async_trait]`): `async fn execute(&self, req: async_graphql::Request, principal: Option<Principal>, source: Source, device_profile: Option<String>) -> async_graphql::Response`. The p2p source runs without the complexity limit. `GraphqlHandle` is a `OnceLock<Arc<dyn GraphqlExecutor>>` newtype; the server inserts it into `ServicesBuilder` before any feature's `provide` and fills it after the schema is built.
  - Server:
    - `#[derive(MergedObject, Default)] #[graphql(name = "RootQueryType")] struct RootQuery(...)` and `RootMutation` (name `RootMutationType`) merging every slice's `graphql::{XQuery, XMutation}`. Each slice exposes empty `Default` structs in this task, and later tasks fill them.
    - `POST` and `GET /api/graphql`, behind the player switch from Task 4. The handler uses `MaybeUser`, then the CSRF layer, then `limit_complexity(200)`, then `absinthe_compat`.
    - `/api/graphiql` only under `cfg(debug_assertions)`.
  - `scripts/sync-graphql-contract.sh <mydia-repo> <commit>` copies `priv/graphql/schema.graphql` and `player/lib/graphql/**/*.graphql` from that commit into `parity/graphql/` with `git show`.
- [ ] **Step 1:** Run the sync script for `870a9ecb0` and commit the snapshot.
- [ ] **Step 2:** Write failing tests:
  - graphql kernel:
    - the copied canonicalizer unit tests
    - `cursor_round_trip_and_after_semantics`: `encode(5) == "Y3Vyc29yOjU="`; `start_offset(Some(encode(5))) == 6`; `start_offset(Some("garbage")) == 1`; `start_offset(None) == 0`
    - `edge_cursors_are_page_relative_page_info_absolute`
    - `node_id_round_trip_and_invalid_prefix`
  - server, with a test slice contributing `secret: String` (guarded) and `hello: String` (public):
    - `unknown_field_uses_absinthe_text`: the message starts with `Cannot query field "nope" on type "RootQueryType".`
    - `unknown_argument_uses_absinthe_text`
    - `anonymous_protected_field_says_authentication_required`
    - `bad_bearer_is_http_401`: HTTP 401 with the Elixir body
    - `media_token_does_not_authenticate_graphql`
    - `complexity_201_rejected_200_accepted`: built from aliased `hello` fields
    - `cookie_post_needs_csrf_header`
    - `executor_handle_runs_p2p_without_complexity_limit`
- [ ] **Step 3:** Run `cargo nextest run -p mydia-graphql -p mydia-server`. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(graphql): player GraphQL kernel, Absinthe-compatible errors, /api/graphql"`.

### Task 4: Player switch and the Flutter web build at `/player`

**Files:**
- Create: `crates/features/streaming/src/{player_switch.rs,player_web.rs}`
- Modify: `crates/features/streaming/src/lib.rs`, `crates/server/src/graphql.rs` (apply the switch)
- Test: `crates/features/streaming/tests/player_web.rs`

**Interfaces:**
- Produces:
  - `player_switch::enabled() -> bool` reads env `ENABLE_PLAYER` (`false` or `0` disables; the default is enabled).
  - `player_switch::layer()` is a tower layer returning the `require_player.ex` 404 (the JSON body with `extensions.code = "PLAYER_DISABLED"` for `/api` paths, plain 404 otherwise).
  - Browser routes `GET /player` and `GET /player/{*path}` (`CurrentUser` via the session cookie; anonymous is a 302 to `/auth/login?next=/player`):
    - The build directory is env `MYDIA_PLAYER_WEB_DIR`. When it is unset or has no `index.html`, every path is 404.
    - Static files get `cache-control: no-cache` and an ETag of the first 32 hex characters of the file's SHA-256. The hash is memoized by `(len, mtime)` and recomputed when the mtime is less than 2 s old. `If-None-Match` gives 304. A gzip sibling is served when `Accept-Encoding` allows it.
    - Missing paths, and `/player` itself, serve `index.html` with `Cache-Control: no-store`. A `<script>window.mydiaConfig = {...}; window.mydiaInitialHash = ...;</script>` is injected before `<script src="flutter_bootstrap.js"`. The config is `{authenticated: true, token: <the session JWT>, userId, username, embedMode: true, locale}`, with keys and escaping as in `player_controller.ex`.
- [ ] **Step 1:** Write failing tests over a temp build dir:
  - `index_injects_config_before_bootstrap`
  - `asset_etag_and_304`
  - `unknown_path_serves_index`
  - `no_build_dir_is_404`
  - `anonymous_redirects_to_login`
  - `player_disabled_404s_graphql_and_player`: env set via a test-only override, `player_switch::set_for_test(false)`
- [ ] **Step 2:** Run `cargo nextest run -p mydia-streaming --test player_web`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(streaming): player switch and Flutter web build at /player"`.

### Task 5: Accounts and system GraphQL

**Files:**
- Create: `crates/features/accounts/src/graphql.rs`, `crates/features/system/src/{compat.rs,hooks.rs,graphql.rs}`
- Test: `crates/features/accounts/tests/graphql.rs`, `crates/features/system/tests/graphql.rs`

**Interfaces:**
- Consumes: Tasks 2 and 3; Phase 1 `Accounts` (login checks, TOTP, API keys, rate limiter).
- Produces:
  - `AccountsQuery.apiKeys`. `AccountsMutation`: `login`, `verifyTotp`, `refreshMediaToken`, `refreshAccessToken`, `createApiKey`, `revokeApiKey`, `deleteApiKey`. Types: `User`, `LoginResult`, `AccessToken`, `MediaToken`, `ApiKey`, `CreateApiKeyResult`, `LoginInput`, `VerifyTotpInput`. Field names, nullability and error texts follow `resolvers/auth_resolver.ex`, `api_key_resolver.ex` and `remote_access_resolver.ex:100-147`.
    - `login` checks `auth.local_enabled` and the same rate-limit buckets as `POST /session`, accepts a username or email, and refuses passkey-only accounts.
      - Without a second factor it calls `DeviceDirectory::login_device(user, deviceId, deviceName, platform)` and returns `{token, user, expiresIn: exp - iat, totpRequired: false}`; the token carries `device_id`.
      - With TOTP it returns `{totpRequired: true, challengeToken}`. The challenge is an HS512 JWT with `typ "totp_challenge"`, 300 s, carrying user_id, login name, device id, name and platform. Its format is ours; the player only echoes it.
    - `verifyTotp` returns the same shape. Errors: `Sign-in expired, please try again`, `Invalid code`.
    - `refreshMediaToken(token)` re-checks the device through `device_active` and keeps the token's permissions.
    - `refreshAccessToken(deviceToken)` goes through `verify_device_token` and is rate-limited per IP with the limits in `remote_access.ex:143-161`.
  - `mydia_system::hooks::InstanceIdentity` (`#[async_trait]`): `async fn instance_id(&self) -> Option<String>`.
  - `SystemQuery.serverCompatibility` (public), with `version` per Global Constraints and `instanceId` from the hook (null without it).
- [ ] **Step 1:** Write failing tests:
  - `login_returns_token_with_device_id`: with a fake `DeviceDirectory`, decode the token and check `device_id`
  - `login_with_totp_then_verify`
  - `login_wrong_password_message_matches_elixir`
  - `refresh_media_token_rejects_revoked_device`
  - `refresh_access_token_with_device_token`
  - `api_key_mutations_round_trip`
  - `server_compatibility_is_public_and_reports_build_version`: `"0.0.0-dev"` with no env
  - `sdl_matches_elixir_for_accounts_and_system_types`: `sdl::definitions` over the types and root fields listed in `crates/features/{accounts,system}/PARITY.toml` `gql:` entries equal the snapshot's
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement as thin resolvers over `Accounts`.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(accounts,system): player GraphQL auth, API keys, serverCompatibility"`.

### Task 6: Library GraphQL types, hooks and item queries

**Files:**
- Create: `crates/features/library/src/graphql/{mod.rs,types.rs,browse.rs}`, `crates/features/library/src/files.rs`
- Modify: `crates/features/library/src/hooks.rs`
- Test: `crates/features/library/tests/graphql_browse.rs`

**Interfaces:**
- Consumes: Phase 1 `scope::restrict`, `Library::detail` internals, `DownloadActivity`.
- Produces:
  - Hooks in `mydia_library::hooks`. Each method takes a batch and is called through an async-graphql `DataLoader` held in request data. Each default (no hook) is stated.
    - `WatchState`:
      - `progress(user, &[ItemKey]) -> HashMap<ItemKey, ProgressData>`, where `ItemKey = Movie(Uuid) | Episode(Uuid)`
      - `watch_status(user, &[Uuid /*item*/]) -> HashMap<Uuid, WatchStatusData>`
      - `next_up(user, &[Uuid /*show*/]) -> HashMap<Uuid, NextUpData>`
      - Default: empty, so `progress` is null and `watchStatus` is unwatched.
    - `MediaPreferences`:
      - `audio(user, &[Uuid]) -> HashMap<Uuid, Vec<String>>`
      - `subtitle(user, &[Uuid]) -> HashMap<Uuid, SubtitlePrefData>`
      - Default: empty.
    - `SubtitleTracks`:
      - `tracks(&[Uuid /*media_file*/]) -> HashMap<Uuid, Vec<SubtitleTrackData>>`
      - `external(&[Uuid]) -> HashMap<Uuid, Vec<SubtitleTrackData>>`
      - Default: empty lists.
    - `FavoriteState`:
      - `is_favorite(user, &[Uuid]) -> HashSet<Uuid>`
      - Default: none.
    - Every field on a library-owned type whose data lives in another slice's table goes through one of these hooks. If the SDL has such a field that fits none, add a method to the closest hook and note it in the slice `AGENTS.md`.
    - The `*Data` structs are plain data defined in `mydia-library`. The implementing slices fill them.
  - `mydia_library::graphql` types, following `media_types.ex` and `common_types.ex` exactly: `Node` (interface: `id`, `parent`, `children` connection, `ancestors`, `isPlayable`), `Movie`, `TvShow`, `Season`, `Episode`, `MediaFile`, `MediaStream`, `MediaSegment` (read-only from `media_segments`), `Artwork`, `CastMember`, `LibraryPath`, `WatchStatus`, `Progress`, `ShowNextUp`, `NodeConnection`/`NodeEdge`, `PageInfo`, `SubtitleTrack` (its `url` and `content` come from hook data; `content` is resolved by the subtitles slice through `SubtitleTracks::content`, added in Task 13).
    - `MediaFile.streamUrl` is `/api/v1/stream/file/<id>`. `directPlayUrl` adds `?strategy=DIRECT_PLAY`.
    - `MediaFile.subtitles` returns `[]` under `seasonEpisodes` (`subtitle_resolver.ex:27-48`).
  - `LibraryQuery`: `node`, `libraries`, `movie`, `tvShow`, `episode`, `seasonEpisodes`. They follow `browse_resolver.ex`, are restricted by the principal, and a hidden item behaves as not found.
  - `Library::playable_file(&self, p: &Principal, r: FileRef) -> Result<PlayableFile, LibraryError>`, with `FileRef = File(Uuid) | Movie(Uuid) | Episode(Uuid)` (exported for Task 10).
    - Movie and episode refs pick the best version file, ported from `FileRanking.best` (highest resolution, then bitrate, versions only: not trashed, no `extra_kind`).
    - `PlayableFile { id, media_item_id, episode_id, local_path: Option<PathBuf>, size, container, video_codec, audio_codec, width, height, bitrate, duration, hdr_format, dolby_vision_profile, dolby_vision_bl_compat_id, streams: Vec<StreamInfo>, mtime }`. Streams come from `media_files.metadata`.
    - `local_path` is `None` for an S3 backend.
    - Outside scope is `NotFound`.
  - `Library::artwork_file(&self, name: &str) -> Option<PathBuf>`, resolved under the generated-media base.
- [ ] **Step 1:** Write failing tests, reusing the Phase 1 `Fixture` builder:
  - `movie_query_shape_matches_elixir_golden`: hand-written golden JSON from `media_types.ex`, keys sorted
  - `season_id_is_node_encoded_others_raw`
  - `node_query_resolves_each_kind`
  - `restricted_user_movie_is_null_and_node_errors_like_elixir`
  - `restricted_user_season_episodes_hidden`
  - `watch_state_hook_feeds_progress`: register a fake `WatchState`
  - `playable_file_picks_highest_resolution_version`
  - `sdl_matches_elixir_for_library_item_types`
- [ ] **Step 2:** Run `cargo nextest run -p mydia-library --test graphql_browse`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(library): player GraphQL item types, cross-slice hooks, playable files"`.

### Task 7: Library GraphQL connections: `movies` and `tvShows`

**Files:**
- Create: `crates/features/library/src/graphql/lists.rs`
- Test: `crates/features/library/tests/graphql_lists.rs`

**Interfaces:**
- Consumes: Task 6; `cursor::paginate` (Task 3).
- Produces: `movies` and `tvShows` connections (`MovieConnection`/`TvShowConnection`, `edges`, `pageInfo`, `totalCount`, default `first` 20). They take the filter and `SortInput { field, direction, seed }` arguments from `query_types.ex`, ported from `browse_resolver.ex` `list_movies`/`list_tv_shows`.
  - `RANDOM` with a seed is deterministic for that seed. Port Elixir's ordering function, and pin it with a golden ordering computed by Elixir for one seed (add the case to `scripts/gen-auth-fixtures.exs` or a sibling script).
  - `LAST_PLAYED` and `WATCH_STATE` read `WatchState`.
- [ ] **Step 1:** Write failing tests:
  - `pagination_after_cursor_skips_to_offset_plus_one`
  - `total_count_ignores_first`
  - `each_sort_field_orders_like_elixir` (one assertion per `SortField`)
  - `random_seed_matches_elixir_golden_order`
  - `restricted_user_lists_and_total_count_hide_items`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(library): movies and tvShows connections with Elixir sort and cursors"`.

### Task 8: Library GraphQL `search`, `recentlyAdded`, `trendingInLibrary` and `calendar`

**Files:**
- Create: `crates/features/library/src/graphql/search.rs`
- Test: `crates/features/library/tests/graphql_discovery.rs`

**Interfaces:**
- Consumes: Phase 1 listing search, `Library::home` recently-added logic, `Library::calendar`.
- Produces:
  - `search` (`SearchResults`/`SearchSection`/`SearchResult`, clamp 1..100, default 20), ported from `search_resolver.ex`. `COLLECTION` results come from `collections` only if that slice registers a hook; otherwise none. Name the hook `SearchExtras`, define it here, and implement it in Task 9.
  - `recentlyAdded` (`RecentlyAddedItem`, default 20), from `discovery_resolver.ex` and `ItemBuilder.recently_added_item`.
  - `trendingInLibrary`: `[]` for type `EPISODE` and for an anonymous caller; otherwise the error `Trending is unavailable right now` (Scope decisions).
  - `calendar` (`CalendarEntry`), over Phase 1 `Library::calendar` with the GraphQL argument names and defaults from `calendar_resolver.ex`.
- [ ] **Step 1:** Write failing tests:
  - `search_sections_and_clamp`
  - `recently_added_matches_home_widget`
  - `trending_returns_elixir_error_text`
  - `calendar_entry_shape_matches_elixir`
  - `restricted_user_search_and_recent_hide_items`
  - `sdl_matches_elixir_for_library_discovery_types`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(library): player GraphQL search, recently added, calendar"`.

### Task 9: Collections: favorites and collection reads

**Files:**
- Create: `crates/features/collections/src/{service.rs,favorites.rs,graphql.rs,hooks_impl.rs}`
- Modify: `crates/features/collections/{Cargo.toml,src/lib.rs}` (depend on `mydia-library`, `mydia-graphql`)
- Test: `crates/features/collections/tests/favorites.rs`

**Interfaces:**
- Consumes: `FavoriteState`, `SearchExtras` (Tasks 6 and 8); library GraphQL types.
- Produces:
  - `Collections` service:
    - `favorites(user, first, after) -> Vec<Uuid>`
    - `toggle_favorite(p, media_item_id) -> bool` (returns the new state)
    - `list(p) -> Vec<CollectionView>`
    - `get(p, id) -> Option<CollectionView>`
    - `items(p, id, first, after) -> Result<Vec<Uuid>, CollectionsError>`
  - Favorites are the user's favorites collection (row shape and creation as in `lib/mydia/collections.ex` since migration 20251228233656). Port visibility rules (private/shared/system) from `collections.ex`.
  - Smart collections: `items` returns `CollectionsError::SmartNotAvailable`, whose message is the Scope decisions text.
  - GraphQL: `favorites` (default 50), `collections`, `collection`, `collectionItems`, `toggleFavorite`, `Collection`, `ToggleFavoriteResult`. Items are mapped to library types through `mydia_library::graphql` loaders.
  - Registers `FavoriteState` and `SearchExtras`.
- [ ] **Step 1:** Write failing tests:
  - `toggle_favorite_creates_collection_lazily_and_flips`
  - `favorites_ordered_like_elixir`
  - `private_collection_hidden_from_other_user`
  - `smart_collection_items_error_text`
  - `restricted_user_favorites_hide_items`
  - `sdl_matches_elixir_for_collections_types`
- [ ] **Step 2:** Run `cargo nextest run -p mydia-collections`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(collections): favorites, collection reads, player GraphQL"`.

### Task 10: Direct play, stream routes and stream links

**Files:**
- Create: `crates/kernel/core/src/plug_crypto.rs`, `crates/features/streaming/src/{direct.rs,stream_link.rs,api.rs}`
- Modify: `crates/features/streaming/{Cargo.toml,src/lib.rs}` (depend on `mydia-library`, `mydia-media`, `mydia-graphql`), `scripts/gen-auth-fixtures.exs`
- Test: `crates/kernel/core/tests/plug_crypto.rs`, `crates/features/streaming/tests/direct.rs`

**Interfaces:**
- Consumes: `Library::playable_file` (Task 6), `range::respond` (Task 1), `StreamUser` (Task 2).
- Produces:
  - `plug_crypto::{sign(secret_key_base, salt, data: &Etf, signed_at_ms: i64, max_age_s: i64) -> String, verify(secret_key_base, salt, token, max_age: Option<Duration>, now) -> Option<Etf>}`. This is `Phoenix.Token`:
    - The key is PBKDF2-HMAC-SHA256 over `secret_key_base` with the salt, 1000 iterations, 32 bytes.
    - The token is `"SFMyNTY." + b64url(payload) + "." + b64url(HMAC-SHA256(key, "SFMyNTY." + b64url(payload)))`.
    - The payload is `term_to_binary({data, signed_at_ms, max_age})`.
    - `Etf` covers the subset needed: binaries, small, large and big integers, atoms (`infinity`), and tuples.
  - `StreamLink::url(user_id, file_id, filename) -> String` uses salt `"external stream"` and the path `/stream/<token>/<filename>`.
  - Browser route `GET /stream/{token}/{filename}`:
    - verify with no max age;
    - re-check the user, an untrashed file and access;
    - every failure is a bare 404;
    - ranged, with `cache-control: private, no-store`.
  - REST `POST /api/v1/streaming/stream-link {media_file_id}` → `{url}` (`CurrentUser`), for the SPA detail page.
  - Legacy routes (`StreamUser`):
    - `GET /api/v1/stream/file/{id}`, `/stream/movie/{id}`, `/stream/episode/{id}`, `/stream/{id}` (= file).
    - With no `strategy` or `strategy=DIRECT_PLAY` they serve the file ranged, with `x-streaming-mode: direct`. `REMUX`, `HLS_COPY` and `TRANSCODE` return 501 until Tasks 12 and 15 replace them.
    - Auto-detection follows `stream_controller.ex:270-352` and uses the candidates from Task 11. Until then, no strategy means direct.
  - Each direct-play request inserts or refreshes a `transcode_jobs` row of type `direct` (port `DirectPlaySession`: one per (file, user), heartbeat, removed after the session timeout).
- [ ] **Step 1:** Extend the fixture script with a `Phoenix.Token.sign(MydiaWeb.Endpoint, "external stream", {user_id, file_id})` token and the test `secret_key_base`. Regenerate.
- [ ] **Step 2:** Write failing tests:
  - `verifies_elixir_stream_link_token`
  - `rust_token_verifies_round_trip_and_rejects_tamper`
  - `stream_file_range_206`
  - `movie_ref_streams_best_version`
  - `missing_file_on_disk_is_404`
  - `restricted_user_stream_is_404`
  - `restricted_user_stream_link_is_404`
  - `stream_link_for_trashed_file_is_404`
  - `s3_backed_file_is_404_with_message`
- [ ] **Step 3:** Run `cargo nextest run -p mydia-core -p mydia-streaming`. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(streaming): direct play routes, Phoenix.Token-compatible stream links"`.

### Task 11: Device profiles, compatibility and candidates

**Files:**
- Create: `crates/features/streaming/src/{profile.rs,compat.rs,candidates.rs,codec_string.rs}`, `crates/features/streaming/src/graphql/{mod.rs,candidates.rs}`
- Test: `crates/features/streaming/tests/candidates.rs`

**Interfaces:**
- Consumes: `PlayableFile`; `GqlCtx.device_profile` and `Source`.
- Produces:
  - `DeviceProfile::parse(header: Option<&str>) -> DeviceProfile` (base64url JSON up to 4 KB; keys `containers`, `videoCodecs`, `audioCodecs`, `hdrFormats`, `codecProfiles`). Anything malformed is `browser_default()`, per `streaming/device_profile.ex:85-198`.
  - `compat::decide(&PlayableFile, &DeviceProfile, can_tonemap: bool) -> Decision { DirectPlay, NeedsRemux, NeedsTranscoding }`, ported from `compatibility.ex:64-194`.
  - `candidates::build(&PlayableFile, Decision) -> Vec<Candidate { strategy, mime, container, video_codec, audio_codec }>` and `candidates::metadata(&PlayableFile, preferred_audio: Vec<String>) -> StreamingMetadata`. Adapt `server/crates/streaming/src/{candidates,compatibility,codec_string}.rs` and verify each against `candidates.ex:110-215` and `codec_string.ex`. Order matters: the player takes the first candidate.
  - REST `GET /api/v1/stream/{content_type}/{id}/candidates` (`StreamUser`) → `{candidates, metadata}` in the Elixir JSON shape.
  - GraphQL `streamingCandidates`: `StreamingCandidatesResult { fileId, candidates, metadata }`. When `Source::P2p { connection: Relay }`, only the `TRANSCODE` candidate is returned (`streaming_resolver.ex:57-62`).
  - The no-strategy auto-detection in Task 10's routes now uses `compat::decide`.
- [ ] **Step 1:** Write failing tests, using `PlayableFile` fixtures and no ffmpeg:
  - `h264_aac_mp4_direct_play_then_transcode`
  - `mkv_h264_remux_list`
  - `hevc_without_profile_support_hls_copy_variants_then_transcode`
  - `hdr_rejected_by_profile_needs_transcoding_when_tonemap_available`
  - `malformed_profile_header_uses_browser_default`
  - `mime_codec_strings_match_elixir` (table)
  - `relay_peer_gets_transcode_only`
  - `sdl_matches_elixir_for_streaming_candidate_types`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(streaming): device profiles, compatibility decision, candidates"`.

### Task 12: Remux

**Files:**
- Create: `crates/features/streaming/src/remux.rs`
- Test: `crates/features/streaming/tests/remux.rs`

**Interfaces:**
- Consumes: `Tools::spawn` (Task 1), audio selection (`hls::audio::select`, which this task defines and Task 15 reuses).
- Produces:
  - `hls::audio::select(&PlayableFile, show_pref: Option<&[String]>, device: Option<&[String]>, config_default: &[String], prefer_default: bool) -> Option<usize>`, ported from `audio_track_selector.ex`. Commentary tracks are skipped. Ties break toward the default flag, then channel count.
  - `remux::stream(tools, &PlayableFile, audio_index: Option<usize>, transcode_audio: bool) -> Result<Body, MediaError>`. Args as `ffmpeg_remuxer.ex:188-261`: `-i IN [-map 0:V:0? -map 0:<a>?] (-c copy | -c:v copy -c:a aac -b:a 128k -ac 2) -movflags +frag_keyframe+empty_moov+default_base_moof -f mp4 -loglevel error pipe:1`. The audio is transcoded when the selected track is not AAC.
    - The body kills ffmpeg when dropped (client disconnect).
    - A 30 s stretch with no output kills ffmpeg.
    - Every 30 s of streaming re-checks access and heartbeats a `transcode_jobs` row of type `remux`.
  - `?strategy=REMUX` on the stream routes: chunked 200, `video/mp4`, `x-streaming-mode: remux`, no Range. HEAD answers 200 with headers only.
- [ ] **Step 1:** Write failing tests (each starts with `let Some(tools) = require_ffmpeg() else { return };`):
  - `remux_mkv_produces_fragmented_mp4`: probe the output bytes written to a temp file
  - `remux_transcodes_ac3_audio_to_aac`
  - `remux_client_disconnect_kills_ffmpeg`: read 64 KiB, drop the body, and the pid is gone within 2 s
  - `audio_selection_prefers_show_pref_and_skips_commentary` (pure)
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(streaming): on-the-fly remux to fragmented MP4"`.

### Task 13: Subtitle tracks and delivery

**Files:**
- Create: `crates/features/subtitles/src/{tracks.rs,format.rs,offset.rs,delivery.rs,api.rs,hooks_impl.rs}`
- Modify: `crates/features/subtitles/{Cargo.toml,src/lib.rs}` (depend on `mydia-library`, `mydia-media`)
- Test: `crates/features/subtitles/tests/{format.rs,delivery.rs,api.rs}`

**Interfaces:**
- Consumes: `Library::playable_file`, `StreamUser`, `Tools`.
- Produces:
  - `Subtitles::tracks(&self, file: &PlayableFile) -> Vec<Track>`:
    - Embedded tracks come from `PlayableFile.streams` (live ffprobe only when the stream list is missing, which leaves `forced`/`hearing_impaired` false), then external tracks from `subtitles` rows.
    - `Track { track_id: TrackId::Embedded(u32) | External(Uuid), language, title, format, forced, hearing_impaired, embedded, deliverable, origin }`.
    - Codec normalisation, titles and the language-name map follow `subtitles/extractor.ex:48-294`.
    - `deliverable` is false for `pgs vobsub dvd_subtitle hdmv_pgs_subtitle dvb_subtitle xsub`.
  - `TrackId::parse(&str)`: all digits is embedded, otherwise a UUID.
  - `format::convert(raw: &str, from, to) -> Result<String, SubtitlesError>`. In-house srt↔vtt and same-format normalisation (strip BOM, CRLF → LF), ported from `format.ex:89-156`. Every other pair goes through ffmpeg temp files.
  - `offset::shift(text, format, offset_ms) -> String` for srt, vtt and ass, ported from `offset.ex`: ASS follows its `Format:` field order, a negative start is clamped to 0, and a cue with a negative end is dropped.
  - `Subtitles::deliver(&self, file: &PlayableFile, track: &str, format: Fmt) -> Result<String, SubtitlesError>`.
    - Formats: `srt | ass | vtt`, otherwise `UnsupportedFormat`. An image track is `ImageSubtitle`.
    - An external row belonging to another file is `Unauthorized`.
    - The offset comes from `subtitle_track_settings`.
    - Embedded output is cached under `mydia-subtitles/<file>/<track>-<hash(mtime,size,offset)>.<fmt>`; any stable hash works. Extraction runs `ffmpeg -v error -y -i IN -map 0:<idx> -f <srt|ass|webvtt> <tmp>`.
  - REST, as legacy routes under `/api/player/v1` (`StreamUser`):
    - `GET /subtitles/{type}/{id}` lists tracks. Embedded `track_id`s are integers in this JSON.
    - `GET /subtitles/{type}/{id}/{track}?format=` (default `srt`) has Content-Type `text/vtt` for vtt and `text/plain; charset=utf-8` otherwise, plus `Content-Disposition: inline; filename="subtitle-<track>.<fmt>"`.
    - Statuses: 400 with a `supported` list, 403 for another file's track, 404 for a hidden or missing file, 415 for an image track.
  - Registers `SubtitleTracks` and adds the method `content(file_id, track_id, format) -> Option<String>` to that hook (Task 6 calls it for `SubtitleTrack.content`). `url` is `/api/player/v1/subtitles/file/<file>/<track>?format=<fmt>`.
- [ ] **Step 1:** Write failing tests:
  - `srt_to_vtt_and_back_match_elixir_goldens`: goldens written from `format.ex` by hand
  - `offset_shift_clamps_and_drops`
  - `ass_offset_respects_format_line`
  - `embedded_srt_extracted_to_vtt` (ffmpeg)
  - `external_track_of_other_file_is_403`
  - `image_track_415`
  - `restricted_user_subtitles_404`
  - `media_token_accepted_on_subtitle_route`
- [ ] **Step 2:** Run `cargo nextest run -p mydia-subtitles`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(subtitles): track listing, conversion, offsets, delivery routes"`.

### Task 14: Subtitles GraphQL and session subtitle files

**Files:**
- Create: `crates/features/subtitles/src/{graphql.rs,image_track.rs}`
- Test: `crates/features/subtitles/tests/{graphql.rs,image_track.rs}`

**Interfaces:**
- Consumes: Task 13.
- Produces:
  - GraphQL:
    - `subtitleContent(mediaFileId, trackId, format = VTT)`: null when the track is missing, hidden, not deliverable, or fails.
    - `subtitleTrackSettings(mediaFileId)`: sorted by `trackRef`; `[]` when hidden.
    - `setSubtitleOffset(mediaFileId, trackRef, offsetMs)`: needs `can_edit_media`, bounded to ±600000, upsert.
    - `subtitleSearch` and `downloadSubtitle` per Scope decisions.
    - Types `SubtitleTrackSetting`, `SubtitleCandidate`, `SubtitleProviderStatus`, `SubtitleSearchPayload`.
  - Session files for HLS (Task 15 calls these):
    - `Subtitles::session_vtt(file, track, dir: &Path) -> Result<PathBuf, SubtitlesError>` writes `subs_<track>.vtt`.
    - `Subtitles::image_track(file, index, dir) -> ImageTrackState { Ready(PathBuf), Pending, Failed }`. It copies with `ffmpeg -v error -y -i SRC -map 0:IDX -c copy -f matroska TMP`, then renames to `subs_<idx>.mks`. The copy runs in the background with a single-flight lock per (file, index), and a failure leaves a `.failed` marker. Files untouched for 7 days are evicted by a sweep spawned in `start`.
- [ ] **Step 1:** Write failing tests:
  - `subtitle_content_null_for_image_track`
  - `set_offset_requires_editor_and_bounds`
  - `track_settings_sorted`
  - `subtitle_search_empty_payload`
  - `image_track_pending_then_ready_single_flight`: two concurrent calls, one ffmpeg run
  - `sdl_matches_elixir_for_subtitles_types`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(subtitles): player GraphQL, session subtitle files"`.

### Task 15: HLS plan, ffmpeg arguments and hardware acceleration

**Files:**
- Create: `crates/features/streaming/src/hls/{plan.rs,args.rs,hwaccel.rs,tonemap.rs,segments.rs}`
- Modify: `crates/features/streaming/src/settings.rs`
- Test: `crates/features/streaming/tests/hls_args.rs`, `crates/features/streaming/tests/hwaccel.rs`

**Interfaces:**
- Produces:
  - Settings defs:

    | key | env | kind | default |
    |---|---|---|---|
    | `streaming.audio_language` | AUDIO_LANGUAGE | List | `original,en` |
    | `streaming.prefer_default_audio_track` | PREFER_DEFAULT_AUDIO_TRACK | Bool | false |
    | `streaming.subtitle_language` | SUBTITLE_PLAYBACK_LANGUAGE | List | empty |
    | `streaming.hwaccel` | HWACCEL | Select `auto off vaapi` | auto |
    | `streaming.hwaccel_device` | HWACCEL_DEVICE | String | unset |

    Labels are the Elixir msgids.
  - `StreamPlan::new(&PlayableFile, PlanInput { max_bitrate_kbps, max_height (min of the request and `streaming.max_transcode_height`), audio_index, start_position, hw: &HwCaps, tonemap: &TonemapCaps }) -> StreamPlan { encode_video: bool, encode_audio: bool, scale_height, bitrate, tonemap: Option<TonemapChain> }`, ported from `stream_plan.ex`. Video is encoded when a bitrate is set, when downscaling is needed, when an HDR source can be tonemapped, or when the codec is not h264. Audio is copied only if it is AAC. The video bitrate is `max_bitrate - 128`, minimum 100.
  - `args::hls(&StreamPlan, input: &Path, dir: &Path, start_number: u32, seek: Option<Seek>) -> Vec<OsString>`, ported argument by argument from `ffmpeg_hls_transcoder.ex:619-837` and `hardware_accel/args.ex`. That covers software libx264, full VAAPI and hybrid paths, tonemap chains (`args.ex:143-176`), `-force_key_frames expr:gte(t,n_forced*4)`, `-hls_time 4`, `segment_%05d.ts` and `-progress pipe:1`.
  - `segments::full_playlist(duration: f64) -> String`: the synthetic VOD playlist (`segment_plan.ex:124-140`). Segment duration is 4 s.
  - `HwAccel` service:
    - `probe(config) -> HwCaps` runs `vainfo` and a test encode through an injectable `CommandRunner` trait (fake in tests).
    - Leases are capped at 3, and background work gets at most 2.
    - `demote(codec)` after a hardware failure.
    - `off` never probes.
    - Port `hardware_accel.ex` and `tonemap.ex` capability detection.
- [ ] **Step 1:** Write failing tests. Each golden arg vector is copied from the Elixir module for the same inputs, with a comment naming the Elixir function:
  - `software_transcode_args_match_elixir`
  - `copy_video_aac_audio_args_match_elixir`
  - `seek_pinned_keyframe_args`
  - `vaapi_full_args_match_elixir`
  - `vaapi_hybrid_args_match_elixir`
  - `hdr_tonemap_software_chain_matches_elixir`
  - `max_transcode_height_caps_request`
  - `full_playlist_uniform_4s_with_endlist`
  - `hwaccel_off_never_probes`
  - `leases_cap_background_to_two`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(streaming): HLS stream plan, ffmpeg arguments, hardware acceleration"`.

### Task 16: HLS sessions and routes

**Files:**
- Create: `crates/features/streaming/src/hls/{session.rs,manager.rs,files.rs,api.rs}`
- Test: `crates/features/streaming/tests/hls_session.rs`

**Interfaces:**
- Consumes: Tasks 12, 14 and 15.
- Produces:
  - `HlsManager` (a service in `Services` and `AppState`; one per process):
    - `start(p, file_id, SessionOpts { mode: Copy|Transcode, max_bitrate, max_height, start_position, playlist_mode: Full|Window, audio_override }) -> Result<SessionInfo { id, duration, start_position, ... }, StreamingError>`
    - `get(p, sid)`, `end(p, sid) -> bool`, `list() -> Vec<SessionSummary>` (for the dashboard)
    - `resolve(p, sid, name: &str, wait: Duration) -> Result<SessionFile { path, content_type, cache_control }, StreamingError>`
    - Sessions are keyed by `(file, user, discriminators)` as in `hls_session_supervisor.ex:106-139`. A matching live session is reused.
    - Each session owns its temp dir, its `ManagedChild` and a `transcode_jobs` row of type `stream`.
    - The duration probe has a 3 s budget.
  - Session behaviour, ported from `hls_session.ex` and `transcode_window.ex`:
    - Every playlist or segment request heartbeats the session.
    - The idle timeout is 30 min, checked every 30 s.
    - On end: kill ffmpeg, remove the dir, delete the job row, publish `streaming::SessionEnded`.
    - FULL mode serves the synthetic playlist. A segment is served if it is on disk. A request within `last_ready + 3` segments waits up to 4 s. Anything further relocates: kill ffmpeg and restart at `idx*4` with `-start_number idx`.
    - WINDOW mode waits up to 30 s for `index.m3u8` (503 on timeout).
    - On a hardware failure, the session retries once in software.
  - Boot (`after_start`): delete HLS dirs older than 24 h and all `transcode_jobs` rows of type `stream` or `direct`.
  - Legacy routes (`StreamUser`):
    - `POST /api/v1/hls/start {media_file_id}` → `{session_id, master_playlist_url (absolute), status: "ready"}`.
    - `DELETE /api/v1/hls/{sid}`.
    - `GET /api/v1/hls/{sid}/index.m3u8`, `/{sid}/{segment}`, `/{sid}/{track_id}/index.m3u8`, `/{sid}/{track_id}/{segment}`.
    - Headers: segments `public, max-age=31536000, immutable`; playlists, `.vtt` and `.mks` `no-cache`. A segment not ready is 503 with `Retry-After: 1`; a pending subtitle is 503 with `Retry-After: 2`; an image subtitle as vtt is 415.
    - `subs_*` names resolve through Task 14.
  - `strategy=HLS_COPY|TRANSCODE` on the stream routes starts a session and returns a 302 to `/api/v1/hls/<sid>/index.m3u8?mode=copy|transcode`, or `{hls_url, duration}` with `?resolve=json`.
  - Events: `streaming::SessionStarted|SessionUpdated|SessionEnded { id }` (topics `streaming.session_*`, audience `MinRole(Admin)`).
- [ ] **Step 1:** Write failing tests (ffmpeg; 12 s synthesized file):
  - `full_mode_playlist_then_first_segment_served`
  - `relocate_restarts_ffmpeg_once`: request segment 2, then segment 2 again, with one restart; assert the `-start_number` of the running child through a test hook exposing its args
  - `window_mode_waits_for_playlist`
  - `same_discriminators_reuse_session`
  - `idle_session_is_reaped_and_dir_removed`: timeout overridden to 1 s via `HlsManager::with_timeouts`
  - `end_kills_ffmpeg_and_deletes_job_row`
  - `boot_cleanup_removes_stale_dirs_and_jobs`
  - `other_users_session_is_404`
  - `stream_route_hls_strategy_redirects_to_playlist`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(streaming): HLS sessions with seek relocation, reaping and routes"`.

### Task 17: Playback progress, watch state and streaming GraphQL

**Files:**
- Create: `crates/features/streaming/src/playback/{progress.rs,on_deck.rs,marks.rs,api.rs}`, `crates/features/streaming/src/{prefs.rs,hooks_impl.rs}`, `crates/features/streaming/src/graphql/{playback.rs,session.rs}`
- Test: `crates/features/streaming/tests/{playback.rs,graphql_playback.rs}`

**Interfaces:**
- Consumes: Tasks 6, 11 and 16; Phase 1 `ActivityRecord`.
- Produces:
  - `Playback` service, ported from `lib/mydia/playback/*`:
    - `update(p, ItemKey, position, duration, origin)`: watched at ≥ 90 %, never auto-cleared. `playback_progress.watched` and `last_watched_at` are always written (see the slice `AGENTS.md`).
    - `get`, `mark_watched`, `mark_unwatched` (deletes the row), `mark_season(p, show, season, bool)`, `mark_up_to(p, episode)`.
    - `continue_watching(p, limit)`: `OnDeck.list`, which counts a row if it is watched or at ≥ 120 s, within 90 days; one card per show via `NextEpisode.determine`; dismissals; limit 20.
    - `up_next`, `unwatched(p, first, after)`, `dismiss(p, item)`.
  - Activity: `playback.started|progressed|finished|unwatched` as `ActivityRecord`s with the Elixir metadata. `progressed` is throttled to 5 % buckets. `started` is published by session, direct and remux starts.
  - Preferences service: `audio_language` and `subtitle_preference` read and set per (user, media item).
  - Registers `WatchState` and `MediaPreferences`.
  - Legacy REST `GET`/`POST /api/v1/playback/{movie|episode}/{id}` (`CurrentUser`; no media token), with the shapes and the 422/404 from `playback_controller.ex`.
  - GraphQL:
    - Mutations: `updateMovieProgress`, `updateEpisodeProgress`, `mark{Movie,Episode,Season}{Watched,Unwatched}`, `markEpisodesUpToWatched`, `removeFromContinueWatching`, `startStreamingSession`, `endStreamingSession`, `setAudioLanguagePreference`, `setSubtitlePreference`.
    - Queries: `continueWatching`, `upNext`, `unwatched`.
    - Types: `ContinueWatchingItem`, `UpNextItem`, `StreamingSessionResult`, `AudioLanguagePreferenceResult`, `SubtitlePreference*`, `RemoveFromContinueWatchingResult`.
    - `startStreamingSession` clamps relay peers to 2000 kbps and 720p (`streaming_resolver.ex:98-193`).
  - The Phase 1 deferrals return here: the REST listing row gains `progress` from `WatchState`, and `playback` is a valid `poster_fields` entry.
- [ ] **Step 1:** Write failing tests:
  - `ninety_percent_marks_watched_and_rewind_keeps_it`
  - `continue_watching_one_card_per_show_next_episode`
  - `dismissal_hides_until_newer_progress`
  - `mark_up_to_marks_same_season_only`
  - `progressed_activity_throttled_to_5_percent_buckets`
  - `elixir_written_row_with_null_watched_on_sqlite_reads_as_unwatched`
  - `rest_playback_shapes_match_elixir`
  - `start_streaming_session_relay_clamped`
  - `restricted_user_cannot_record_progress_for_hidden_item`
  - `sdl_matches_elixir_for_playback_types`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(streaming): playback progress, continue watching, streaming GraphQL"`.

### Task 18: Offline downloads

**Files:**
- Create: `crates/features/streaming/src/downloads/{options.rs,manager.rs,api.rs}`, `crates/features/streaming/src/graphql/downloads.rs`
- Test: `crates/features/streaming/tests/downloads.rs`

**Interfaces:**
- Consumes: `Tools`, `HwAccel` leases, `DownloadUser`.
- Produces:
  - `options(&PlayableFile) -> Vec<DownloadOption>`: "Original", then "1080p (Full HD)", "720p (HD)" and "480p (SD)" where the height is ≤ the source's (unknown counts as 1080). The estimate is `round(size * (h/src_h)^2)`. Status, progress and actual size come from any existing job (`download_service.ex:260-321`).
  - `TranscodeJobs` manager: two concurrent transcodes, a FIFO queue, global jobs keyed by (file, resolution) per the partial unique index.
    - "original" completes immediately with `output_path` = the source.
    - Other resolutions use libx264 `-preset medium -crf 23`, `scale=-2:H`, AAC 128k, fragmented MP4, with `-progress` parsed into `progress`. Args are ported from `ffmpeg_mp4_transcoder.ex:468-517`. Output goes to the temp path in Global Constraints.
    - `cancel` kills ffmpeg and deletes the row and the output, never the source.
    - Jobs left `pending` or `transcoding` at boot are marked `failed` with the error `interrupted by restart`. Elixir loses them silently; this deviation is recorded in notes.
    - Publishes `streaming::DownloadJobUpdated { id }` (topic `streaming.job_updated`, `MinRole(Admin)`).
  - Legacy REST, with the shapes from `download_controller.ex`:
    - `GET /api/v1/download/{content_type}/{id}/options`
    - `POST .../prepare` (default 720p)
    - `GET /download/job/{id}/status`
    - `DELETE /download/job/{id}`
    - `GET /download/job/{id}/file` (`DownloadUser`): 202 while pending, ranged when ready, 500 when failed; touches `last_accessed_at`.
  - GraphQL: `downloadOptions`, `prepareDownload`, `downloadJobStatus`, `cancelDownloadJob` and their result types.
- [ ] **Step 1:** Write failing tests:
  - `options_skip_resolutions_above_source_and_estimate_size`
  - `prepare_original_is_ready_immediately`
  - `prepare_480p_transcodes_and_serves_file` (ffmpeg)
  - `third_job_queues_until_slot_free`
  - `cancel_kills_transcode_and_deletes_output`
  - `interrupted_jobs_marked_failed_on_boot`
  - `media_token_download_permission_on_file_route`
  - `restricted_user_cannot_prepare_hidden_item`
  - `sdl_matches_elixir_for_download_types`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(streaming): offline download transcodes"`.

### Task 19: Trickplay files and dashboard API

**Files:**
- Create: `crates/features/streaming/src/{thumbnails.rs,dashboard.rs}`, `crates/features/system/src/stats.rs`
- Test: `crates/features/streaming/tests/dashboard.rs`, `crates/features/system/tests/stats.rs`

**Interfaces:**
- Produces:
  - Legacy routes `GET /api/v1/media/{id}/thumbnails.vtt` and `.jpg` (`CurrentUser`, file access checked). They serve `media_files.vtt_blob`/`sprite_blob` from the generated-media base with `cache-control: public, max-age=31536000`. 404 `{"error":"No thumbnails available for this file"}` when the column is null or the file is missing.
  - REST `/api/v1/streaming` (`AdminUser`):
    - `GET /dashboard` → `{sessions: [SessionSummary {id, user, title, mode, plan, progress, started_at}], jobs: [pending|transcoding download jobs], recent: [finished jobs]}`
    - `DELETE /jobs/{id}`
  - REST `GET /api/v1/system/playback-stats?days=30` (`AdminUser`) → `{plays_per_day: [{date, count}], recent_plays: [...]}`, from `events` rows of type `playback.started`, ported from `playback/stats.ex`. The days are UTC dates.
- [ ] **Step 1:** Write failing tests:
  - `thumbnails_404_without_blob`
  - `thumbnails_served_with_cache_header`
  - `dashboard_lists_live_session_and_queued_job`
  - `non_admin_dashboard_403`
  - `plays_per_day_counts_started_events`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run; `pnpm -C web gen:api`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(streaming,system): trickplay files, dashboard and playback stats API"`.

### Task 20: `mydia-net`, remote access config and the p2p host

**Files:**
- Create: `crates/kernel/net/{Cargo.toml,src/lib.rs}`, `crates/features/remote_access/src/{config.rs,relays.rs,host.rs,settings.rs,hooks_impl.rs}`
- Modify: `Cargo.toml`, `crates/features/remote_access/{Cargo.toml,src/lib.rs}`
- Test: `crates/kernel/net/tests/client.rs`, `crates/features/remote_access/tests/host.rs`

**Interfaces:**
- Produces:
  - `mydia_net::Client::new(&Config) -> Client`: one `reqwest::Client` with the proxy rule `lib/mydia/net` applies to the "other" category (`proxy.url`, `proxy.other`, `proxy.bypass`) and a generic `mydia/<BUILD_VERSION>` user agent. Methods: `get_json`, `post_json`, `delete`, each with a timeout argument.
  - Settings defs: `remote_access.enabled` (env ENABLE_REMOTE_ACCESS, Bool, default true) and `remote_access.relay_urls` (env IROH_RELAY_URL, comma-separated List, every entry must be `https://`). The Phase 1 config API's out-of-scope note for `remote_access.relay_urls` is removed.
  - `RemoteAccess` service:
    - `config()`: the oldest `remote_access_config` row, created with a new `instance_id` when absent (`Provision`).
    - `set_direct_urls(Vec<String>)`, `detected_direct_urls()` (port `DirectUrls.detect_all`).
    - `enabled()`.
    - `status() -> {enabled, endpoint_addr: Option<String>, connected_peers: usize}`.
  - `relays::resolve(config, net, data_dir) -> Vec<String>`. First match wins: configured URLs; `GET <metadata relay>/client-config` `p2p.relays` (3 s timeout); the cached `relays.json` next to the keypair; `https://cae1-1.relay.mydia.dev`. The metadata relay is `METADATA_RELAY_URL`, then `RELAY_URL`, then `https://relay.mydia.dev`.
  - `P2pHost` (started in `start` when enabled): loads or creates the keypair (Global Constraints), starts `mydia_p2p_core::Host` with the relays and `P2P_BIND_PORT`, pumps its events (`ready` stores `node_addr` enriched with local IPs, plus peer connect, disconnect and type-change), and hands requests to the `P2pHandler` (Task 22). It restarts when `settings.config_reloaded` changes `remote_access.*`, and shuts down on server shutdown.
  - Registers `InstanceIdentity` (the config's `instance_id`) and `DeviceDirectory` (`remote_devices`):
    - `login_device`: find or create by (user, `client_device_id`) with an unusable token hash, as `login_changeset`.
    - `verify_device_token`: Argon2 over non-revoked devices.
    - `touch`: throttled to 300 s; online means seen within 900 s.
  - GraphQL `remoteAccessStatus`.
- [ ] **Step 1:** Write failing tests:
  - `relay_list_precedence` (fake HTTP server via axum on localhost)
  - `relay_urls_reject_http`
  - `provision_creates_instance_id_once`
  - `existing_keypair_file_keeps_node_id`: write 32 known bytes, start the host config builder, and the node id equals the public key derived by `iroh::SecretKey::from_bytes`
  - `login_device_reuses_client_device_id`
  - `device_token_verifies_until_revoked`
  - `proxy_url_applies_to_other_category`
- [ ] **Step 2:** Run `cargo nextest run -p mydia-net -p mydia-remote-access`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(remote_access): config, relays, p2p host lifecycle, device directory"`.

### Task 21: Devices, claim codes and pairing

**Files:**
- Create: `crates/features/remote_access/src/{devices.rs,claims.rs,pairing.rs,graphql.rs,api.rs,browser.rs}`
- Test: `crates/features/remote_access/tests/{claims.rs,devices.rs}`

**Interfaces:**
- Consumes: Task 20; `Accounts::issue_access_token`/`issue_media_token` (Task 2); `mydia_p2p_core::pairing_seal::seal_claim`.
- Produces:
  - `Devices` service:
    - `list(user)`: includes revoked devices.
    - `revoke(p, id)`: owner only; sets `revoked_at`.
    - `delete(p, id)`, `clear_inactive(user)`: deletes devices that are offline or revoked.
    - `register_node(p, node_id)`: needs `p.device_id`; a revoked device is refused with the Elixir message and details.
  - `Claims::generate(p) -> ClaimCode { code, expires_at, relay_registered }`, from `remote_access.ex:466-574`:
    - refused when disabled;
    - 6 characters from `ABCDEFGHJKMNPQRSTUVWXYZ23456789` by rejection sampling;
    - TTL 300 s;
    - seal `(code, node_addr, instance_id)`;
    - insert the row;
    - `POST <relay>/pairing/v2/claim {lookup_key, sealed}`; `relay_registered` is whether that returned 204.
  - `Pairing::handle(claim_code, device_name, device_type, device_os) -> PairingResponse { success, media_token, access_token, device_token, error, direct_urls }`:
    - The claim must be live. Guesses are limited globally to 10 per 300 s under the key `p2p:pairing`.
    - In one `write_txn`: create the device (platform = type, else os, else `unknown`; the device token is 32 random bytes as base64 without padding, stored as Argon2), touch it, and consume the claim with a conditional UPDATE (`used_at IS NULL AND expires_at > now`).
    - After commit: fire-and-forget `DELETE <relay>/pairing/v2/claim/<lookup_key>`, and publish `remote_access::ClaimConsumed { user_id }` (topic `remote_access.claim_consumed`, audience `UserOrMinRole(user, Admin)`).
  - A sweep at start deletes expired claims after 5 s.
  - GraphQL: `devices`, `revokeDevice`, `registerDeviceNode`, `generateClaimCode`, types `RemoteDevice`, `RevokeDeviceResult`, `ClaimCode`, `RemoteAccessStatus`.
  - REST `/api/v1/remote_access`:
    - `CurrentUser`: `GET /devices`, `POST /devices/{id}/revoke`, `DELETE /devices/{id}`, `POST /devices/clear-inactive`, `POST /claims` → `{code, expires_at, relay_registered, qr: {instance_id, node_addr, claim_code}}`, `GET /status`.
    - `AdminUser`: `GET /config` → `{enabled, enabled_source, relay_urls, relay_urls_source, direct_urls, detected_direct_urls, node_id, relay_connected, relay_url, connection_type}`, `PUT /config {enabled?, relay_urls?, direct_urls?}` (writes through `mydia_settings::Settings::upsert` for the settings keys).
  - Browser route `GET /admin/devices` → 302 `/devices`.
- [ ] **Step 1:** Write failing tests:
  - `claim_code_alphabet_length_and_ttl`
  - `relay_registered_false_when_relay_down`
  - `pairing_consumes_claim_once_under_race`: two concurrent `handle` calls with one code; exactly one succeeds
  - `eleventh_guess_in_window_refused`
  - `paired_tokens_authenticate`: the access token works on GraphQL, and the media token works on a stream route
  - `revoked_device_media_token_refused`
  - `register_node_requires_device_claim`
  - `sdl_matches_elixir_for_remote_access_types`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run; `pnpm -C web gen:api`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(remote_access): devices, claim codes, pairing"`.

### Task 22: Requests over p2p

**Files:**
- Create: `crates/features/remote_access/src/p2p/{handler.rs,graphql.rs,hls.rs}`
- Modify: `crates/features/remote_access/Cargo.toml` (depend on `mydia-streaming`)
- Test: `crates/features/remote_access/tests/p2p.rs`

**Interfaces:**
- Consumes: `GraphqlHandle` (Task 3); `HlsManager::resolve` (Task 16); download job files (Task 18); `Library::playable_file` and `artwork_file` (Task 6); `Authenticator`.
- Produces:
  - `P2pHandler::handle(req: MydiaRequest, peer: PeerInfo) -> P2pReply`. The transport layer in `host.rs` writes the reply with `Host::send_response`, `send_hls_header`/`send_hls_chunk`/`finish_hls_stream` or `stream_file_range`. Each request has a 25 s deadline and requests are bounded by a semaphore of 512.
    - `Pairing` → Task 21.
    - `GraphQL { query, variables, operation_name, auth_token, device_profile }`:
      - The principal comes from `auth_token` verified as an access token. A failure means anonymous, not an error.
      - The handler touches the device and executes through `GraphqlExecutor` with `Source::P2p { connection }`.
      - It replies `GraphQLResponse { data, errors }` with JSON strings as `server.ex:446-561` builds them.
    - `HlsStream { session_id, path, range_start, range_end, auth_token }`:
      - `direct:<file_id>`: the file's bytes, ranged.
      - `download:<job_id>`: the job output.
      - `artwork:<name>`: `artwork_file`.
      - otherwise an HLS session file through `resolve`, waiting up to 2 min for readiness.
      - The header is `HlsHeader { status, content_type, content_length, content_range, cache_control }`, with the same statuses as HTTP.
    - Other variants reply with the core's `unsupported_request_type` error.
- [ ] **Step 1:** Write failing tests against `P2pHandler` directly (no network):
  - `graphql_over_p2p_has_no_complexity_limit`
  - `graphql_over_p2p_invalid_token_is_anonymous`
  - `relay_peer_candidates_transcode_only`
  - `hls_direct_range_header_and_bytes`
  - `restricted_user_p2p_direct_is_404`
  - `unknown_variant_unsupported`
  - `two_hosts_end_to_end_graphql`: real iroh hosts on loopback with no relay; runs only when `MYDIA_TEST_P2P=1`, otherwise returns early, and is documented in the slice `AGENTS.md`
- [ ] **Step 2:** Run. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run, then run once with `MYDIA_TEST_P2P=1`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "feat(remote_access): GraphQL and HLS over p2p"`.

### Task 23: SPA `/play/:type/:id` and detail page playback

**Files:**
- Create: `web/src/features/streaming/{routes.tsx,PlayPage.tsx,deviceProfile.ts,*.test.ts(x)}`, `web/e2e/streaming.spec.ts`
- Modify: `web/src/features/library/{DetailPage.tsx,ListingPage.tsx,PosterCard.tsx}`, `web/e2e/fixtures/library.sql` (add a real synthesized file path; `seed.ts` generates a 6 s mp4 with ffmpeg into a temp library path), `web/package.json` (`hls.js`)

**Interfaces:**
- Consumes: Tasks 10, 11, 16 and 17.
- Produces:
  - `/play/:type/:id`, ported from `playback_live/show.ex` and `assets/js/hooks/video_player.js:153-341`.
    - `buildDeviceProfile()` probes `MediaCapabilities`, `MediaSource.isTypeSupported` and `canPlayType`, and returns the base64url JSON header.
    - The page fetches candidates with that header, picks the first playable one, and plays `/api/v1/stream/...?strategy=` in a `<video>`, using hls.js for HLS strategies.
    - It resumes from saved progress and posts `/api/v1/playback/...` on the cadence the Elixir hook uses.
  - Detail page: a Play button per item and episode, "Copy stream link" (Task 10), the default expanded season switched to the next episode's season, and progress bars.
  - Listing: the progress bar and the `playback` poster field.
- [ ] **Step 1:** Write failing Vitest tests:
  - `device_profile_lists_supported_codecs` (mocked `MediaCapabilities`)
  - `picks_first_playable_candidate`
  - `resume_position_from_progress`
- [ ] **Step 2:** Write the e2e test `streaming.spec.ts::play_movie_direct_and_record_progress`: open the seeded movie, press Play, wait for `video.currentTime > 1`, navigate away, and the listing shows a progress bar.
- [ ] **Step 3:** Run `pnpm -C web test`. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run unit tests, build and e2e. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(web): play page and playback on detail and listing pages"`.

### Task 24: SPA `/admin/dashboard`

**Files:**
- Create: `web/src/features/streaming/{AdminDashboardPage.tsx,AdminDashboardPage.test.tsx}`; extend `web/e2e/streaming.spec.ts`; add the sidebar entry (Elixir msgid)

**Interfaces:**
- Consumes: Task 19 endpoints; SSE topics `streaming.session_*` and `streaming.job_updated`.
- Produces: `/admin/dashboard` with Now Playing (session cards with user, title, mode, plan and progress), background download jobs with Cancel, recent activity, and a plays-per-day chart over 30 days. Follow the `dataviz` skill for the chart. Layout and msgids follow `admin_dashboard_live/index.ex`. It refetches on the SSE topics and every 60 s.
- [ ] **Step 1:** Write failing tests:
  - `renders_sessions_and_cancels_job`
  - `chart_has_one_bar_per_day`
- [ ] **Step 2:** Write the e2e test `streaming.spec.ts::dashboard_shows_active_hls_session`: start a session with `request.post('/api/v1/hls/start')` and see it listed.
- [ ] **Step 3:** Run. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run unit tests, build and e2e. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(web): admin playback dashboard"`.

### Task 25: SPA `/devices` and `/admin/remote-access`

**Files:**
- Create: `web/src/features/remote_access/{routes.tsx,DevicesPage.tsx,AdminRemoteAccessPage.tsx,*.test.tsx}`, `web/e2e/remote_access.spec.ts`; register routes and sidebar entries

**Interfaces:**
- Consumes: Task 21 REST; SSE `remote_access.claim_consumed`.
- Produces:
  - `/devices` (any logged-in user), from `devices_live/index.ex` and `pairing_components.ex`:
    - The device list (name, platform, last seen, online badge, revoked badge) refreshes every 10 s.
    - Revoke, delete and "clear inactive", behind confirmations.
    - The pairing modal shows the code with a countdown and the QR of `qr` JSON, plus the unregistered-relay warning. It closes on `claim_consumed`.
  - `/admin/remote-access` (admin), from `admin_remote_access_live/{index,components}.ex`:
    - The enable toggle, read-only with an ENV badge when env-set.
    - P2P status, refreshed every 10 s.
    - The direct URLs editor with the detected URLs.
    - The relay URLs field, locked when env-set.
- [ ] **Step 1:** Write failing tests:
  - `pairing_modal_counts_down_and_closes_on_event`
  - `env_locked_toggle_is_read_only`
  - `revoke_confirms_then_calls_api`
- [ ] **Step 2:** Write e2e tests:
  - `remote_access.spec.ts::generate_claim_code_and_revoke_device`: the code appears; a device created through the test seed is revoked
  - `remote_access.spec.ts::admin_devices_redirects`
- [ ] **Step 3:** Run. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run unit tests, build and e2e. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "feat(web): devices and remote access pages"`.

### Task 26: Whole-schema gate and player documents

**Files:**
- Create: `crates/server/tests/player_contract.rs`
- Modify: `crates/kernel/graphql/src/sdl.rs` if canonicalization gaps appear

**Interfaces:**
- Consumes: every GraphQL task.
- Produces:
  - `sdl_equals_elixir`: `canonicalize(schema.sdl()) == canonicalize(parity/graphql/schema.graphql)`. On a mismatch it prints both set differences.
  - `every_player_document_validates`: every operation in `parity/graphql/player/**/*.graphql` (fragments resolved) validates against the schema with no errors.
  - `every_non_public_root_field_requires_auth`: executes each root field anonymously with minimal arguments and expects `Authentication required`.
  - `player_documents_execute_on_fixture_library`: runs the player's `MoviesFiltered`, `TvShowDetail`, `SeasonEpisodes`, `MovieDetail`, `StreamingCandidates`, `MydiaContinueWatching`, `Search` and `ServerCompatibility` documents on the Phase 1 fixture library as an admin and as a restricted user, with no errors. Restricted results omit the hidden items.
- [ ] **Step 1:** Write the tests.
- [ ] **Step 2:** Run `cargo nextest run -p mydia-server --test player_contract`. Expected: FAIL on whatever is still missing.
- [ ] **Step 3:** Fix every reported gap in the owning slice. The fix belongs in the slice, never in the canonicalizer, unless the difference is purely presentational, such as description text or the order of built-in directives.
- [ ] **Step 4:** Run the full workspace tests. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "test(graphql): whole-schema SDL gate and player document validation"`.

### Task 27: Differential replay for the player API

**Files:**
- Create: `parity/replay/player.toml`
- Modify: `parity/src/replay.rs` (support `headers` per request and GraphQL `body` from a `.graphql` file plus variables), `scripts/replay.sh` (accept the request file)
- Test: `parity/tests/replay.rs`

**Interfaces:**
- Consumes: the Phase 1 replay tool.
- Produces:
  - Request entries may set `document = "parity/graphql/player/<op>.graphql"` with `variables = {...}`, which turns into `POST /api/graphql`. They may also set `headers = { "X-Mydia-Device-Profile" = "..." }`.
  - `player.toml` covers the documents listed in Task 26, `streamingCandidates` with two device profiles, `GET /api/v1/stream/{content_type}/{id}/candidates`, `GET /api/player/v1/subtitles/file/{file_id}`, a ranged `GET /api/v1/stream/file/{file_id}` (status and headers only), `GET /api/v1/playback/movie/{movie_id}`, and `serverCompatibility`. Ignore `$..version` and `$..instanceId`.
- [ ] **Step 1:** Write the failing test `graphql_document_entry_posts_query_and_variables`.
- [ ] **Step 2:** Run `cargo nextest run -p mydia-parity`. Expected: FAIL.
- [ ] **Step 3:** Implement. Run `scripts/replay.sh` with `player.toml` against a copy of a real install on SQLite and on Postgres. Fix mismatches in the slices, or add an `ignore` with a comment naming a recorded deviation.
- [ ] **Step 4:** Run. Expected: PASS and zero replay mismatches.
- [ ] **Step 5:** Commit: `git commit -m "feat(parity): differential replay for the player API"`.

### Task 28: Ledgers, roadmap, slice docs, exit check

**Files:**
- Modify: `crates/features/{streaming,subtitles,remote_access,library,accounts,collections,system}/{PARITY.toml,AGENTS.md}`, `crates/kernel/PARITY.toml`, `docs/plan/roadmap.md`, `docs/plan/parity.md` (generated), root `AGENTS.md`

**Interfaces:**
- Consumes: every earlier task's tests as evidence.
- [ ] **Step 1:** Update ledgers:
  - `verified` with evidence:
    - every `gql:` entry, except those left `wip` by Scope decisions;
    - `route:FORWARD /api/graphql` and `/api/graphiql` (kernel);
    - the streaming, subtitle-serving and remote-access routes;
    - `page:/play/:type/:id`, `/admin/dashboard`, `/devices`, `/admin/remote-access`;
    - the tables used;
    - config keys `streaming.*` and `remote_access.*`.
  - `wip` with notes for `collectionItems` on smart collections, `subtitleSearch`, `downloadSubtitle` and `trendingInLibrary`.
  - `todo` with a Phase 3 note for `job:Mydia.Jobs.ThumbnailGeneration`, `job:Mydia.Jobs.SubtitleSearch`, `job:Mydia.Jobs.SubtitleResync`, `config:subtitle_providers.*`, `integration:subtitle:*`, `page:/admin/subtitle-providers` and `table:media_hashes`/`subtitle_provider_configs`.
  - Record each deliberate deviation in its entry's `notes`: VTT extraction, the invalid cursor, the S3 404, and interrupted downloads marked failed.
  - Run `cargo run -p mydia-parity -- check --junit target/nextest/ci/junit.xml --junit web/test-results/junit.xml`. Expected: no problems.
- [ ] **Step 2:** Update `docs/plan/roadmap.md`:
  - Phase 2 → **Done** once Step 4 passes; Phase 3 → **Current**.
  - Add the Phase 2 scope decisions as one line each under Phases 2 and 3.
  - Add to Slice map changes: the cross-slice GraphQL hooks, `mydia-media`/`mydia-graphql`/`mydia-net` as kernel crates, and that the whole player schema shipped in Phase 2.
- [ ] **Step 3:** Update each touched slice's `AGENTS.md` (public API, hooks provided and consumed, tests, ffmpeg and p2p test switches). Update root `AGENTS.md`: the GraphQL conventions, `MediaUser`, the ffmpeg rule and `MYDIA_REQUIRE_FFMPEG`, `MYDIA_TEST_P2P`, `MYDIA_PLAYER_WEB_DIR` and `ENABLE_PLAYER`, and `scripts/sync-graphql-contract.sh`. Run `cargo run -p mydia-parity -- report`.
- [ ] **Step 4:** Exit check, by hand, on a copy of a real install, on SQLite and again on Postgres. Start `mydia serve` with `MYDIA_PLAYER_WEB_DIR` pointing at a Flutter web build from `../mydia/player` at `870a9ecb0`, and with the install's `p2p_keypair.bin`.
  1. With the unchanged native Flutter player, already paired with the Elixir server: browse, play one direct-play movie, play one file that needs a transcode and seek far ahead, switch subtitles, mark an episode watched, download a 480p copy, and confirm Continue Watching. Do this over HTTP and over p2p.
  2. Pair a second device with a typed claim code.
  3. Repeat the browse and play steps in `/player`.
  4. Confirm no ffmpeg process remains after stopping playback (`pgrep ffmpeg`).
  5. Run `scripts/replay.sh` with `player.toml` with zero mismatches.
  Record the date, the player version and the database sizes in the roadmap's Phase 2 exit line.
- [ ] **Step 5:** Run `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo nextest run --workspace && pnpm -C web test && pnpm -C web build && pnpm -C web e2e`. Expected: PASS.
- [ ] **Step 6:** Commit: `git commit -m "docs: Phase 2 ledgers verified, roadmap updated"`.

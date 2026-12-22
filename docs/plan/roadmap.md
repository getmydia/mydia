# Roadmap

The phases of the port (spec §9), the slices and LiveView pages in each, and what
is in progress. Numbers (surface counts, percent verified) live in the generated
[parity report](parity.md), not here. Slice ownership of every surface is in
`parity/slices.toml`; each slice's progress is in its `PARITY.toml`.

Each phase ends with a milestone that can be run against a copy of a real install.
Within a phase, slices are independent. A slice's SPA pages are ported in the same
phase as its backend.

## Phase 0: Foundation (**Done**)

- Workspace, kernel crates, the `Feature` trait, the server binary.
- Jobs implementation decided: in-house, reusing Elixir's `oban_jobs` table
  (see [decision 0001](../decisions/0001-jobs.md)).
- Baseline schema on both backends, generated entities, adoption of existing
  databases, the two-backend test harness, dialect helpers.
- Parity generator, a `PARITY.toml` per slice, report, CI enforcement; slice map
  finalized (see "Slice map changes" below).
- SPA skeleton: shell, routing, theming, generated API client, embedded in the binary.
- Shared crates copied in.

**Exit:** the binary starts against an existing Elixir database on SQLite and
Postgres; the parity report lists every surface, all `todo` (or `dropped` with a
reason). Checked by hand against databases migrated by Elixir mydia on both
backends (`scripts/capture-baseline.sh` documents producing the Postgres one).

Open:

- CI not yet run on GitHub: the workflow (`.github/workflows/ci.yml`) has only
  been exercised locally, step by step.

## Phase 1: Web UI on a real library (M1) (**Current**)

| Slice | Scope | Pages |
|---|---|---|
| `accounts` | login, sessions, user management, API keys | `/setup`, `/profile`, `/admin/users`, `/admin/api-keys` |
| `library` (read) | browsing, media detail, episodes, files; basic edits | `/`, `/movies`, `/movies/:id`, `/tv`, `/tv/:id`, `/media/:id`, `/calendar` |
| `settings` | library paths, general config | `/admin/settings`, `/admin/library-paths` |
| `system` | status page, activity feed | `/admin/status`, `/activity` |

Events and the activity feed over SSE.

Moved out of Phase 1:

- `/admin/dashboard` → Phase 2 (`streaming`): Elixir's dashboard shows HLS
  sessions, plays and transcodes, all owned by `streaming`.
- `/sections/:id`, `/sections/new` and the exclusion of exclusive sections from
  `/movies`, `/tv` and the counts → Phase 3 (`collections`): sections are pinned
  smart collections in the `collections` table.
- `POST /api/v1/media/:id/match` (needs the metadata provider) and
  `GET /api/v1/library/export` (needs quality profile names) → Phase 3.

**Exit:** on a copy of a real install, on both backends, an admin logs in to the
SPA, browses the whole library and manages users and library paths. Those pages
and routes are `verified`; differential replay runs for `/api/v1`.

Exit check passed 2026-12-15 on installs built by Elixir mydia 870a9ecb0
(`scripts/replay.sh --init`: 230 migrations and a seeded library of 2 movies and
1 show with 3 episodes, then an admin with TOTP, a readonly user, an API key and
a library path added through Elixir's contexts). It has not yet been run on a
copy of a real install. Sizes: SQLite
1.7 MB (1 712 128 bytes), Postgres 14 MB (14 251 699 bytes, `pg_database_size`).
On each, `mydia serve` on a copy: sign-in with password and TOTP, `/movies`,
`/tv`, a show's detail page, `/calendar`, a user and an API key created and
deleted, a library path added and removed, `/activity` and `/admin/status`
(scripted Playwright run); `scripts/replay.sh` 14 requests, all match.

Phase 1 is not marked Done: exit-list pages below still stay `ported`, so the
exit criterion is not fully met, and the Done call is left to the user.

Still open (in Phase 1 scope):

- `/media/:id` (and `/movies/:id`, `/tv/:id`): the timeline (Elixir reads it
  from the `events` table, which `system` stores). Success flashes and the Lock
  category checkbox starting from the current override are now ported.
- `/admin/users`: the unrated-items count in the access modal. The last-admin
  hint on the role select now disables it.
- `/movies`, `/tv`: the anime nudge and the batch move action. Grid density,
  the category override marker, re-scan, Add/Import links, batch auto search,
  batch delete and the reclassify and edit batch actions are now ported.
- `/profile` and `/admin/settings` are `ported` by design (deferred parts below).

## Phase 2: Player-ready (**Current**)

| Slice | Scope | Pages |
|---|---|---|
| `streaming` | direct play, HLS, remux, candidates, trickplay, offline downloads, playback progress, the Flutter web build at `/player`; the playback dashboard | `/play/:type/:id`, `/admin/dashboard` |
| `subtitles` (serving) | subtitle tracks and content for the player | |
| `remote_access` | device pairing, p2p | `/devices`, `/admin/remote-access` |

Player GraphQL for these slices.

Finishes Phase 1 pages: the playback progress bar on `/movies` and `/tv`; the
hide-player toggle on `/profile` follows the server's player flag.

Scope decisions:

- The whole player GraphQL schema ships in Phase 2, including the fields `library`, `accounts`, `collections` and `system` own: the player calls them and the SDL gate compares whole schemas.
- `collections` ships favorites, `toggleFavorite`, `collections`, `collection` and `collectionItems` for manual collections. (Phase 3 later added smart `collectionItems`, counts and posters.)
- `subtitleSearch` and `downloadSubtitle`: the Phase 2 placeholders were completed in Phase 3 with subtitle providers, the management REST routes and the `SubtitleSearch`/`SubtitleResync` workers.
- `trendingInLibrary` was completed in Phase 3 with the metadata relay's curated lists.
- `job:Mydia.Jobs.ThumbnailGeneration`: ported in Phase 3 (still nothing in Elixir enqueues it but tests).
- Files on S3 storage backends: direct play proxies S3 objects since Phase 3; remux, HLS and thumbnail generation read S3 objects through presigned URLs (see the streaming ledger).
- Deliberate fixes: embedded subtitles are extracted to VTT with `-f webvtt` (Elixir passes `vtt`, which ffmpeg rejects); a `cursor:<non-integer>` starts at offset 1 instead of raising; a download interrupted by a restart is marked `failed` and download progress really moves (Elixir's never does); a deleted device's media token is 401 `Invalid device` (revoked: 403); an embedded bitmap subtitle is 415 and an unknown embedded index 404 (Elixir: 500); the `/player` config JSON escapes `<`, `>` and `&`; an invalid `ENABLE_PLAYER`, `ENABLE_REMOTE_ACCESS` or relay URL turns the feature off (Elixir refuses to boot).
- `/admin/dashboard` (moved here from Phase 1) is ported with its backend in `streaming` and reads plays per day from `system` through the SPA (`streaming` does not depend on `system`).

Status: all player GraphQL fields are `verified` (the Phase 2 `wip` placeholders were completed in Phase 3; the gates are the whole-schema SDL comparison, player document validation and execution in `mydia-server::player_contract`, and the differential replay below). The streaming, subtitle-serving and remote-access routes, tables and config keys are `verified` except the two preference tables and `media_segments` (no test writes them). Still `ported`, with the gaps in their `notes`: `/play/:type/:id` (no subtitle/audio-track selection on the play page; the Up Next poster uses the show poster; no touch gestures or double-click fullscreen), `/devices` (timestamp time-zone preference fallback; e2e runs with remote access off) and `/admin/dashboard` (generic "Episode" titles, UTC day buckets, no player-off gate on the hub tabs).

**Exit:** the unchanged Flutter player (native and web) works against mydia-rs;
player GraphQL and player routes are `verified`.

Exit check, automated part passed 2026-12-16: the player schema equals Elixir's
(mydia 870a9ecb0), every player document validates and runs on the fixture
library, `scripts/replay.sh --requests parity/replay/player.toml` replays 70
requests against Elixir on SQLite and on Postgres with no mismatches, and
`cargo nextest run --workspace` (916 tests, `MYDIA_REQUIRE_FFMPEG=1`),
`pnpm -C web e2e` and `parity check --junit` pass. **Pending a human, so Phase 2
is not marked Done and Phase 3 is not Current:** the manual check with the
unchanged native Flutter player (already paired with an Elixir server) on a copy
of a real install, on SQLite and Postgres, with `MYDIA_PLAYER_WEB_DIR` at a
Flutter web build from `../mydia/player` at `870a9ecb0` and the install's
`p2p_keypair.bin`: browse, play a direct-play movie, play a file that needs a
transcode and seek far ahead, switch subtitles, mark an episode watched, download
a 480p copy and confirm Continue Watching, over HTTP and over p2p; pair a second
device with a typed claim code; repeat browse and play in `/player`; confirm
`pgrep ffmpeg` is empty after stopping playback. Record the date, player version
and database sizes here when it is done, then mark Phase 2 Done and Phase 3
Current.

## Phase 3: Library management

| Slice | Scope | Pages |
|---|---|---|
| `library` (management) | scanning, import, organization, duplicates, trash, storage backends | `/import`, `/review`, `/admin/duplicates`, `/admin/trash`, `/admin/storage-backends` |
| `metadata` | metadata through metadata-relay, discover | `/discover` |
| `collections` | collections, favorites, smart spaces, sections | `/collections`, `/collections/:id`, `/admin/smart-space`, `/sections/:id`, `/sections/new` |
| `subtitles` (providers, sync) | provider search, download, resync | `/admin/subtitle-providers` |
| `library_api` | the Library GraphQL schema | |

Finishes Phase 2:

- `collectionItems` for smart collections and the smart-collection counts and posters (`collections`); `subtitleSearch`, `downloadSubtitle` and the provider types, config, jobs and integrations (`subtitles`); `trendingInLibrary` (`metadata`).
- `ThumbnailGeneration` is ported (Elixir has no LRU sweep of the output cache, only an unread `last_accessed_at`, so none is ported); playback of files on S3 storage backends; on-the-fly codec probing of a never-analyzed file; media segment detection (`media_segments` is read only in Phase 2).

Finishes Phase 1 pages:

- `/`: hero, trending, regional and shelves (`metadata`, `collections`), the
  storage breakdown.
- `/movies`, `/tv`: exclusion of exclusive sections, re-scan, add, import, the
  anime nudge, and the delete, move and add-to-collection batch actions.
- Detail page: subtitles, target library, the poster picker, fix match.
- `/admin/library-paths`: the maintenance menu (reorganize, reclassify, bulk
  rename, sidecar cleanup), Export, S3 reachability and file sampling;
  `LibraryPathSync` (runtime library paths copied into rows at startup).
- `/profile`: the add-defaults section (`Mydia.Media.AddDefaults`: library,
  monitoring and search-on-add defaults for adding media; its quality profile
  select needs `quality`, Phase 4).

**Exit:** a library can be fully managed without automation.

Status (2026-12-16, started while Phase 2's manual check is pending): landed
on `main` are the jobs kernel (`mydia-jobs` on `oban_jobs`), `metadata` (relay
client, `/discover`, `trendingInLibrary`, its Oban workers and cron, and the
scanner's `CandidateMatcher` seam), `library_api` (the Library GraphQL schema
with its SDL gate, `Query.lookup` and the revision clock), `collections` (smart
rules, sections, Smart Space, smart `collectionItems` and the
`SmartSpaceCleanup` cron), subtitle providers (`subtitleSearch`,
`downloadSubtitle`, `/admin/subtitle-providers`, the `SubtitleSearch` and
`SubtitleResync` workers), storage backends (S3 direct play), trash (the
cleanup cron and `TrashAction`), duplicates, library scanning, file analysis,
segment detection, `ThumbnailGeneration`, organization (`LibraryMove`,
`LibraryRename`, `LibraryReorganize`, `SidecarCleanup`, `MonitoringRepair`,
`ShowFileRepair`, `MediaReclassify`) with their REST triggers, catalog export
and poster candidates, the remaining `media.*` settings, and `system`'s jobs
admin (with its `/admin/jobs` SPA page), changelog, errors and metrics APIs.
Landed early (Phase 4 scope, ledgers updated): `quality` (profiles and custom
formats: REST CRUD with built-in formats and regex validation, release
scoring, the `/admin/quality` and `/admin/custom-formats` SPA pages), `vpn`
(the 14 `vpn.*` settings, the Gluetun control client and status API) and
`requests` (REST CRUD and the `/requests` and `/admin/requests` SPA pages).
The 2026-12-16 porting session also landed the next parallel wave: the
`library` import/review pipeline (promotion/`FileIngest`, `MetadataLookup`,
`ImportRun` and Apply/Delete/Rematch workers, `/api/v1/library/import/*` routes,
the `/import` and `/review` SPA pages), `import_lists` jobs/cron/routes/a TMDB
add hook and the `/admin/import-lists` page, `media_servers` (configs, Jellyfin
client, watch sync, jobs/cron, routes and `/admin/media-servers`), `downloads`
(client adapters, queue lifecycle, monitoring/blacklist/removal jobs, path
mappings, routes and `/downloads`, `/admin/clients`, `/admin/path-mappings`,
`/admin/release-blacklist` pages) and `indexers` (config/tracker rules,
Newznab/Jackett/Prowlarr/built-in Cardigann adapters, search, jobs/cron, routes
and `/admin/indexers`, `/search` pages). Next: Cardigann WASM/login/sessions,
and the remaining ledger approximations (`library_api` add/remove/search/download
control are implemented but stay `ported` pending evidence). The `plugins`,
`accounts` OIDC/TOTP/passkeys, `media_servers`, `quality`, `vpn` and `requests`
slices have also landed (see their ledgers). Simplified ports
carry `SIMPLIFIED` markers (root `AGENTS.md`, "Simplified code"); `rg
SIMPLIFIED` lists them for the sweep.

## Phase 4: Automation

| Slice | Scope | Pages |
|---|---|---|
| `quality` | quality profiles, custom formats | `/admin/quality`, `/admin/custom-formats` |
| `indexers` | indexers (including the Cardigann WASM guest), release search, automatic upgrades | `/admin/indexers`, `/search` |
| `downloads` | download clients, monitoring, blacklist, path mappings | `/downloads`, `/admin/clients`, `/admin/path-mappings`, `/admin/release-blacklist` |
| `import_lists` | import lists | `/admin/import-lists` |
| `requests` | media requests | `/requests`, `/admin/requests` |
| `vpn` | VPN | |

Finishes Phase 1 pages:

- `/calendar`: Search and Search all on the missing panel.
- `/movies`, `/tv`: batch auto search.
- Detail page: downloads, quality profile.
- `/admin/users`: the request statistics column.
- `/activity`: the search and job-failure detail panels; `/admin/status`: the
  download client and indexer counts and the stuck-upgrades alert.
- `media.default_quality_profile_id` registered with `.direct_lookup()`.

**Exit:** request → search → grab → download → import works end to end.

## Phase 5: Extensibility and operations

| Slice | Scope | Pages |
|---|---|---|
| `plugins` | wasmtime; existing WASM plugins and the plugin SDK ABI keep working | `/admin/plugins`, `/integrations`, `/plugins/:slug`, `/plugins/:slug/activity` |
| `media_servers` | media servers, sync runs, watch sync | `/admin/media-servers` |
| `system` (rest) | jobs page, changelog, update check, health, metrics, error tracker | `/admin/jobs`, `/changelog` |
| `accounts` (rest) | OIDC, WebAuthn, TOTP | |

Remaining settings and admin pages.

Finishes Phase 1 pages:

- `/profile`: avatar upload, two-factor enrolment and recovery codes, passkeys,
  the OIDC link; passkey sign-in (until then a passkey-only account signs in
  with a recovery code).
- `/admin/settings`: themes, proxy, VPN, Smart Space and the other language keys.
- `/`: the `system_health` widget; `/admin/status`: the update badge and
  changelog link.

**Exit:** every ledger entry is `verified` or `dropped`.

## Phase 6: Cutover

One Docker image for both databases; an upgrade guide for existing installs; a
beta period alongside Elixir; merge into the main mydia repository.

## Slice map changes

Where the finalized map (`parity/slices.toml`) differs from spec §3.3 or settles
something §3.3 leaves open. Surfaces are mapped by what they do for users.

- `events` → `system`, not kernel: `Mydia.Events` is the persisted audit trail behind `/activity` (`events` table, `EventCleanup`); the kernel's events crate is only the in-process bus.
- `upgrades` → `indexers`, not `system`: `Mydia.Upgrades` and `UpgradeSweep`/`UpgradeFinalize` are automatic quality and audio-language upgrades of files on disk, not application upgrades (the update check stays in `system`). Not `quality` either: an upgrade sweep searches indexers and grabs through downloads, so a `quality` slice owning it would create a dependency cycle with `indexers`/`downloads`.
- `Mydia.Settings` `*_configs` tables go to the slice they configure, not `settings`: `quality_profiles`, `quality_profile_custom_formats`, `custom_formats` → `quality`; `download_client_configs`, `path_mapping_configs` → `downloads`; `indexer_configs`, `tracker_rule_configs` → `indexers`; `media_server_configs`, `media_server_user_links` → `media_servers`; `plugin_configs` → `plugins`; `subtitle_provider_configs` → `subtitles`; `storage_backends` → `library`. `settings` keeps `config_settings` and `library_paths` (Phase 1 scope).
- `media_requests` table (schema under `Mydia.Media`) → `requests`.
- `transcode_jobs` table (schema under `Mydia.Downloads`) and `/api/v1/download/*` (`Api.DownloadController`) → `streaming`: they are the player's offline downloads, not download clients.
- `ThumbnailGeneration` job and `/api/v1/media/:id/thumbnails.*` → `streaming` (trickplay).
- `discover_ignored_titles` table (schema under `Mydia.Accounts`) → `metadata`, with `/discover`.
- `/player` (`PlayerController`, the Flutter web build) → `streaming`.
- Player GraphQL subtitle preferences (`SubtitlePreference`, `setSubtitlePreference`) → `streaming`, next to their `subtitle_language_preferences` table (schema under `Mydia.Streaming`); subtitle tracks, search and offsets stay in `subtitles`.
- Player GraphQL `MediaSegment`, `media_segments` and segment detection jobs → `library` (detected during library analysis), though the player consumes them.
- Player GraphQL watch state (`continueWatching`, `upNext`, `unwatched`, `mark*Watched`, progress) → `streaming` (`playback` context); `toggleFavorite`/`favorites` → `collections` (favorites are a collection since 20251228233656).
- `error_tracker_*` tables and `/admin/errors` (the ErrorTracker library, no Ecto schema in `lib/mydia`) → `system`.
- `/api/graphql` and `/api/graphiql` → `kernel` (schema assembly, spec §3.4); `/api/library/graphql` → `library_api`.
- Config sections map to the slice they configure (`[config]`); `server`, `database`, `logging`, `proxy` and `oban` → `kernel`.
- `jobs` context has no slice: each Oban worker is mapped by module, so a new worker fails `parity sync` until it is placed.
- Phase 2 kernel crates: `mydia-media` (ffmpeg/ffprobe `Tools`, `ManagedChild`, probing, ranged responses), `mydia-graphql` (the player schema's context, auth guard, Absinthe-compatible errors, cursors, SDL helpers) and `mydia-net` (the one outbound HTTP client with `Mydia.Net`'s proxy rules). The whole player GraphQL schema shipped in Phase 2 even where the owning slice (`library`, `accounts`, `collections`, `system`) is otherwise a later phase's.
- Cross-slice player hooks, so the dependency graph stays acyclic: `mydia_library::hooks::{WatchState, MediaPreferences}` (implemented by `streaming`), `SubtitleTracks` (`subtitles`), `FavoriteState` and `SearchExtras` (`collections`), `LibraryPathDirectory` (`settings`); `mydia_http::auth::{Authenticator (with `media_token` and `stream_link`), SessionProfiles}` (`accounts`); `mydia_accounts::hooks::DeviceDirectory` and `system`'s `InstanceIdentity` (`remote_access`).
- Phase 2 dependency edges beyond the spec's list: `remote_access` → `library` (p2p serves library files and artwork), `streaming` → `subtitles` (session VTT and bitmap tracks), `streaming`/`subtitles`/`collections` → `library` for visibility; `streaming` does not depend on `system` and `subtitles` never on `streaming`.
- The ENABLE_PLAYER switch lives in `streaming` (`player_switch`) and the server applies it by path prefix over the assembled router, including `/api/player/v1` from `subtitles`.
- Credentials: passwords (bcrypt), Guardian JWTs (`server.guardian_secret_key`),
  API keys (Argon2id), TOTP secrets (Plug.Crypto `XCP.` tokens under
  `server.secret_key_base`) and recovery codes use Elixir's formats, so
  accounts, keys and the player's tokens keep working across a switch in either
  direction. Keep both secrets when moving an install.
- Sessions: the SPA signs in with the `mydia_session` cookie (HttpOnly,
  `SameSite=Lax`, a Guardian access JWT, 30 days). Elixir's Phoenix `_mydia_key`
  session cookie is not read, so browser users sign in again after switching
  servers; bearer tokens and API keys carry over.
- Dropped, with reasons in `[dropped]` (and in the kernel ledger): `ratchet`, `dead_code`, `demo` (development tools, no surfaces), `perf` (`perf_rollups`, developer diagnostics via `bin/mydia rpc` only), `table:user_favorites` (deprecated, never read or written). Dropped tables remain in the baseline schema.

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
| `library` (read) | browsing, media detail, episodes, files; basic edits | `/`, `/movies`, `/movies/:id`, `/tv`, `/tv/:id`, `/media/:id`, `/sections/:id`, `/sections/new`, `/calendar` |
| `settings` | library paths, general config | `/admin/settings`, `/admin/library-paths` |
| `system` (dashboard) | admin dashboard, status page, activity feed | `/admin/dashboard`, `/admin/status`, `/activity` |

Events and the activity feed over SSE.

**Exit:** on a copy of a real install, on both backends, an admin logs in to the
SPA, browses the whole library and manages users and library paths. Those pages
and routes are `verified`; differential replay runs for `/api/v1`.

## Phase 2: Player-ready

| Slice | Scope | Pages |
|---|---|---|
| `streaming` | direct play, HLS, remux, candidates, trickplay, offline downloads, playback progress, the Flutter web build at `/player` | `/play/:type/:id` |
| `subtitles` (serving) | subtitle tracks and content for the player | |
| `remote_access` | device pairing, p2p | `/devices`, `/admin/remote-access` |

Player GraphQL for these slices.

**Exit:** the unchanged Flutter player (native and web) works against mydia-rs;
player GraphQL and player routes are `verified`.

## Phase 3: Library management

| Slice | Scope | Pages |
|---|---|---|
| `library` (management) | scanning, import, organization, duplicates, trash, storage backends | `/import`, `/review`, `/admin/duplicates`, `/admin/trash`, `/admin/storage-backends` |
| `metadata` | metadata through metadata-relay, discover | `/discover` |
| `collections` | collections, favorites, smart spaces | `/collections`, `/collections/:id`, `/admin/smart-space` |
| `subtitles` (providers, sync) | provider search, download, resync | `/admin/subtitle-providers` |
| `library_api` | the Library GraphQL schema | |

**Exit:** a library can be fully managed without automation.

## Phase 4: Automation

| Slice | Scope | Pages |
|---|---|---|
| `quality` | quality profiles, custom formats | `/admin/quality`, `/admin/custom-formats` |
| `indexers` | indexers (including the Cardigann WASM guest), release search, automatic upgrades | `/admin/indexers`, `/search` |
| `downloads` | download clients, monitoring, blacklist, path mappings | `/downloads`, `/admin/clients`, `/admin/path-mappings`, `/admin/release-blacklist` |
| `import_lists` | import lists | `/admin/import-lists` |
| `requests` | media requests | `/requests`, `/admin/requests` |
| `vpn` | VPN | |

**Exit:** request → search → grab → download → import works end to end.

## Phase 5: Extensibility and operations

| Slice | Scope | Pages |
|---|---|---|
| `plugins` | wasmtime; existing WASM plugins and the plugin SDK ABI keep working | `/admin/plugins`, `/integrations`, `/plugins/:slug`, `/plugins/:slug/activity` |
| `media_servers` | media servers, sync runs, watch sync | `/admin/media-servers` |
| `system` (rest) | jobs page, changelog, update check, health, metrics, error tracker | `/admin/jobs`, `/changelog` |
| `accounts` (rest) | OIDC, WebAuthn, TOTP | |

Remaining settings and admin pages.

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
- Dropped, with reasons in `[dropped]` (and in the kernel ledger): `ratchet`, `dead_code`, `demo` (development tools, no surfaces), `perf` (`perf_rollups`, developer diagnostics via `bin/mydia rpc` only), `table:user_favorites` (deprecated, never read or written). Dropped tables remain in the baseline schema.

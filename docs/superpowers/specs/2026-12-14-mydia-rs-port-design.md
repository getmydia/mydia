# mydia-rs: Porting the mydia server to Rust

- **Date:** 2026-12-14
- **Status:** Draft, awaiting review
- **Source of truth for behaviour:** `../mydia` (Elixir/Phoenix), tracked commit `870a9ecb0` at the time of writing

## 1. Goal

mydia-rs is a complete replacement for the mydia Elixir server, written in Rust. When it is done it:

- implements every server feature, including the web UI (admin and user pages), the player GraphQL API, the REST API, the Library API, background automation and plugins;
- opens an existing mydia install's database and config unchanged, on SQLite and Postgres;
- works with the Flutter player (native and web) with no player changes.

The Flutter player is out of scope. It stays in `mydia/player` and keeps evolving there.

### Why Rust

- **One binary.** One executable with the web UI embedded, one Docker image for both databases. Elixir needs a BEAM release and picks its database at compile time, so it ships one image per database.
- **Contributors.** Elixir has a small contributor pool. Rust and TypeScript have far larger ones.

Every technology choice below is checked against these two reasons: prefer mainstream, well-documented crates and patterns over clever ones.

### Relationship to mydia

mydia-rs is developed separately so it does not disturb mydia. Its long-term destination is the main mydia repository. Until then:

- mydia is the source of truth for behaviour. The parity ledger (§7) records which mydia commit mydia-rs tracks.
- Code that mydia-rs needs from `mydia/native` is **copied** into mydia-rs, not referenced. Drift is reconciled when the two repositories merge.
- `mydia/server` (the earlier player-only Rust server) is **not** the foundation. It is SQLite-only, has its own reduced schema and was built without automation. Individual pieces are adapted into slices (§3.5).
- Where new player API work lands while both servers exist is deliberately left open. It is settled when the repositories merge.

## 2. Decisions at a glance

| Topic | Decision |
|---|---|
| Scope | Full replacement of the Elixir server, Flutter player excluded |
| Code organization | Feature slices: one Cargo crate per feature, over a small kernel |
| Database access | SeaORM 2.x, with sea-query + sqlx as the escape hatch |
| Databases | SQLite and Postgres, chosen at runtime from the connection URL |
| Schema | Same as Elixir: a baseline migration equal to Elixir's current schema; existing databases are adopted in place |
| Web UI | TypeScript SPA, embedded in the binary, organized by feature like the backend |
| SPA API | REST + OpenAPI (generated from Rust), live updates over Server-Sent Events |
| Player API | GraphQL (async-graphql), a first-class evolving API kept equal to the Elixir SDL at the tracked commit |
| Library API | GraphQL, ported as a surface like any other |
| Shared native crates | Copied in from `mydia/native` |
| Tracking | Everything in the repo: a generated parity ledger plus a markdown roadmap; no issue board |
| First milestone | The web UI on a real library (Phase 1) |

## 3. Architecture

### 3.1 Workspace layout

```
mydia-rs/
  Cargo.toml                 workspace, shared dependency versions, lints
  crates/
    kernel/                  shared plumbing, no business logic
      core/                  IDs, error conventions, clock, pagination, permissions
      db/                    connection (SQLite|Postgres), baseline schema + entities,
                             migration runner, dialect helpers, two-backend test harness
      jobs/                  persistent job queue, retries, uniqueness, cron
      events/                in-process pubsub bus
      http/                  axum + OpenAPI + async-graphql kernel, auth extractors,
                             SSE, the Feature trait
      config/                layered config (file, env, database overlay), same keys as Elixir
      net/                   outbound HTTP client, proxy/egress rules
    features/                one crate per feature slice (§3.3)
    shared/                  crates copied from mydia/native (§3.5)
    server/                  the binary: registers features, embeds the SPA, CLI
  web/                       TypeScript SPA
    src/features/<feature>/  same split as crates/features
  parity/                    inventory generator, reports
  docs/
    plan/                    roadmap (phases, status)
    superpowers/specs/       design documents
```

### 3.2 Feature slices

A slice is one crate under `crates/features/` that owns one area of the product end to end. It contains:

- domain logic and its public service API;
- its SeaORM entities and queries for the tables it owns;
- its migrations made after the baseline;
- its REST routes and OpenAPI paths;
- its player GraphQL types and resolvers, if any;
- its job workers and cron entries;
- its event types;
- its settings keys;
- its tests;
- `PARITY.toml`, its share of the parity ledger;
- `AGENTS.md`, a short description of the slice for people and AI tools: what it owns, its public API, where its tests are.

Each slice exposes one value implementing the kernel's `Feature` trait. The server binary registers every feature. A feature contributes:

- an axum `Router` mounted under `/api/v1/<feature>/…`;
- OpenAPI paths and schemas, merged into one document;
- player GraphQL query, mutation and subscription roots, merged with async-graphql `MergedObject`/`MergedSubscription`;
- migrations, collected and applied in global timestamp order;
- job workers and cron schedules;
- settings definitions.

**Rules**

1. Slices depend on kernel crates freely.
2. A slice uses another slice only through that slice's public service API, never its entities or tables. Cargo's dependency graph enforces this, and the graph has no cycles.
3. Cross-slice reactions go through events where possible (e.g. `downloads` emits "download completed"; `library` reacts by importing), which avoids dependency cycles.
4. Slices are coarse: roughly one per Elixir context group (§3.3). Many thin slices lead to duplicated code.
5. The API layers are thin. REST handlers and GraphQL resolvers call the slice's service API and contain no business logic.

### 3.3 Slice map

This is the proposed mapping from Elixir contexts (`lib/mydia/*`) to slices. The inventory generator (§7) assigns every Elixir surface to one slice. This table is finalized in Phase 0 when that assignment is first run.

| Slice | Elixir contexts | Phase |
|---|---|---|
| `accounts` | accounts, auth (password, sessions/JWT, API keys; OIDC, WebAuthn and TOTP land in Phase 5) | 1 |
| `settings` | settings, config (as a feature), locale | 1 |
| `library` | library, library_search, media, storage, import_candidates | 1 (read), 3 (management) |
| `system` | health, metrics, crash_reporter, feedback, changelog, update_check, upgrades, release | 1 (dashboard), 5 (rest) |
| `streaming` | streaming, playback, player | 2 |
| `subtitles` | subtitles, subsync | 2 (serving), 3 (providers, sync) |
| `remote_access` | remote_access, p2p | 2 |
| `library_api` | library_api (Library GraphQL schema) | 3 |
| `metadata` | metadata (through metadata-relay only) | 3 |
| `collections` | collections, smart_space | 3 |
| `quality` | quality (profiles, custom formats) | 4 |
| `indexers` | indexers, search | 4 |
| `downloads` | downloads | 4 |
| `import_lists` | import_lists | 4 |
| `requests` | media_requests | 4 |
| `vpn` | vpn | 4 |
| `plugins` | plugins, integrations | 5 |
| `media_servers` | media_server, sync, watch_sync | 5 |

Kernel, not slices: events, jobs, net, db, repo helpers, query_helpers. Not ported: `ratchet` (an Elixir-repo quality gate, not a product feature), `dead_code`, `perf`, `demo` (to confirm during inventory; anything dropped gets a `dropped` ledger entry with a reason).

### 3.4 Kernel

- **core:** typed IDs, the error convention (each slice defines its error enum with `thiserror`; `http` maps them to REST and GraphQL errors), clock abstraction for tests, cursor and page types, roles and permissions.
- **db:** §4.
- **jobs:** the Oban replacement. A database-backed queue with named queues, retries with backoff, unique jobs, scheduled jobs and cron. It must match the Oban semantics mydia relies on (uniqueness keys, cron cadence, retry limits), because the parity ledger lists every worker and cron entry. Decided in `docs/decisions/0001-jobs.md`: written in-house, not on `apalis`, because apalis cannot express Oban's state- and period-scoped uniqueness, the deduplication signal, or enqueueing inside the caller's transaction. It uses Oban's existing `oban_jobs` table (already in the baseline schema), so pending jobs survive adoption, `/admin/jobs` keeps its data model, and Elixir can still run on the same database; Elixir and Rust must never run workers against one database at the same time.
- **events:** a typed in-process pubsub bus built on `tokio::sync::broadcast`. It feeds the SSE endpoint and GraphQL subscriptions, and carries cross-slice reactions.
- **http:** axum server setup, auth extractors (session cookie, bearer JWT, API key, media token, the same precedence and scopes as the Elixir pipelines), OpenAPI document assembly with `utoipa`, the SSE endpoint, GraphQL schema assembly, static asset serving.
- **config:** file + env + database-overlay layering, with the same keys and precedence as Elixir so existing `config.yaml` files and env vars keep working.
- **net:** one shared `reqwest` client with the proxy and egress rules from `Mydia.Net`.

### 3.5 Code brought in from elsewhere

Copied from `mydia/native` into `crates/shared/`:

- `mydia_p2p_core` (iroh p2p; must stay protocol-identical to what the player uses)
- `mydia_media_names` (filename parsing)
- `mydia_subsync`
- `mydia_plugin_sdk`, `mydia_plugin_macros`
- `cardigann_guest`

`mydia_p2p` (the Rustler NIF wrapper) is not needed; mydia-rs calls `p2p_core` directly.

Adapted from `mydia/server` into the slices that own them, rewritten against SeaORM and the kernel:

- password hashing and JWT issuing (`auth`) → `accounts`
- the `streaming` crate and the range, remux and subtitle HTTP handlers → `streaming`, `subtitles`
- library walk, ffprobe and sidecar parsing → `library`
- the SDL canonicalizer and parity test → `parity/` and the player GraphQL tests
- the lint configuration → workspace `Cargo.toml`

## 4. Data layer

### 4.1 SeaORM on both backends

- SeaORM 2.x, async, on sqlx. The backend is chosen at runtime from the database URL (`sqlite://…` or `postgres://…`), so one binary serves both.
- Queries are written once with SeaORM/sea-query, which generates the right SQL for each backend.
- Where the ORM gets in the way, a slice may use sea-query + sqlx directly. Hand-written SQL that differs per backend lives only in `kernel/db`'s dialect helpers.
- SeaORM does not check queries at compile time. This is covered by running every slice's tests on both backends (§8).

### 4.2 Dialect helpers

A port of `Mydia.DB`: a small module in `kernel/db` exposing the operations whose SQL differs between backends, chiefly JSON access (`json_extract` on SQLite, `->>` / `jsonb_*` on Postgres) and timestamp arithmetic. At the time of writing, Elixir has 66 `fragment(...)` calls across 27 files, mostly JSON access. Slices never write backend-specific SQL themselves.

### 4.3 SQLite settings

The settings pinned in `Mydia.DB.Baseline` are pinned in mydia-rs too and are not operator-configurable: WAL journal, `synchronous=NORMAL`, 64 MB cache, in-memory temp store, foreign keys on, 30 s busy timeout, and **`BEGIN IMMEDIATE` for every transaction** (the fix for mydia issue #283).

### 4.4 Same schema, baseline migration, adoption

- The baseline migration in `kernel/db` reproduces the schema Elixir produces after its 229 migrations at the tracked commit, for SQLite and for Postgres. It is derived from databases migrated by Elixir, not hand-written.
- Baseline entities are generated with `sea-orm-cli generate entity` from those databases, then moved into the slices that own each table. The ownership of each table is recorded in the slice map.
- **Adoption:** at startup, if mydia-rs finds an Elixir `schema_migrations` table at the baseline version, it records the baseline as applied in its own migration table and continues. If the Elixir database is older, mydia-rs refuses to start and tells the operator to upgrade mydia first. If it is newer (mydia moved on), mydia-rs refuses to start and names the unknown migrations.
- **After the baseline,** new migrations live in the owning slice, named with a UTC timestamp. The runner collects every registered feature's migrations and applies them in global timestamp order.
- While the Elixir server is still the source of truth, a schema change in mydia is ported as a mydia-rs migration, and the parity diff (§7) flags it.

## 5. APIs

### 5.1 REST + OpenAPI (the SPA's API)

- The existing `/api/v1` admin and player routes are ported with the same paths and behaviour.
- New routes for the SPA are added under `/api/v1/<feature>/…`. They replace the direct context calls LiveView makes today.
- The OpenAPI document is generated from the handlers with `utoipa` and served at `/api/v1/openapi.json`. The SPA's TypeScript client and types are generated from it, so the SPA has no handwritten API models. CI fails if the committed generated client is stale.
- Auth: session cookie for the SPA, bearer JWT and API keys for scripts, media tokens only where Elixir accepts them (streaming, downloads, subtitles).

### 5.2 Live updates: Server-Sent Events

`GET /api/v1/events` streams events from the bus, filtered by topic and by what the user may see. The SPA subscribes once and updates its query cache when an event arrives. This covers what LiveView pushes today: download, job and scan progress, the activity feed, health changes and plugin activity.

### 5.3 Player GraphQL

- A first-class, evolving API whose client is the Flutter player. It is not frozen and not a compatibility shim.
- Built with async-graphql. Each slice contributes its part of the schema. Conventions match the Elixir schema: Relay node IDs and connections, the same cursor encoding, the complexity limit (200), the same auth behaviour (resolvers check authentication; media tokens do not authenticate here).
- Served at `/api/graphql`, plus the GraphQL playground in development builds.
- **Parity gate:** the canonicalized Rust SDL must equal the canonicalized Elixir SDL at the tracked mydia commit. When the player's schema changes in mydia, re-running the inventory turns the change into `todo` entries.

### 5.4 Library API

`/api/library/graphql`, its own schema and API-key auth, complexity limit 2000. Ported as a surface like any other, with its own SDL equality gate, in Phase 3.

### 5.5 Other HTTP surfaces

Every other route in `router.ex` is a ledger entry: the Flutter web build at `/player` (served with content-hash ETags and `cache-control: no-cache`, as `MydiaWeb.PlayerAssets` does), external-player stream links, plugin frames, webhooks, OIDC callbacks, health checks, legacy redirects.

## 6. Web UI

- A TypeScript single-page app in `web/`. Its source tree mirrors the slices: `web/src/features/<feature>/` holds that feature's pages, components and API hooks.
- React with TypeScript, Vite, TanStack Router and TanStack Query, and an `openapi-fetch` client generated from the OpenAPI document (chosen for the size of the contributor pool).
- Styling carries over from the current UI: Tailwind and daisyUI, the existing themes and design tokens, including custom theme export.
- The production build is embedded in the binary (`rust-embed` or equivalent) and served with hashed filenames and long-lived caching; `index.html` is not cached.
- The SPA covers every LiveView page in `router.ex` (user pages, the 23 admin pages, plugin pages). Each page is a ledger entry (§7) and is ported in the same phase as its backend slice.
- Translations: the Elixir gettext catalogs are converted into the SPA's i18n format, so existing translations are kept.

## 7. Parity tracking

Everything lives in the repo. There is no issue board for the port.

### 7.1 Surfaces

Parity is measured at what users, the player and existing installs can observe, not at Elixir functions or modules.

| Surface | Listed from | Entry ID example |
|---|---|---|
| Player GraphQL fields | Elixir SDL export | `gql:Query.movies` |
| Library API GraphQL fields | Library SDL export | `libgql:Query.items` |
| HTTP routes | `router.ex` | `route:GET /api/v1/stream/:id` |
| LiveView pages | `router.ex` live routes | `page:/admin/indexers` |
| Database tables | migrated Elixir databases | `table:downloads` |
| Jobs and cron entries | Oban workers, cron config | `job:Mydia.Jobs.MonitorDownloads` |
| Settings and config keys | config schema | `config:library.paths` |
| Integrations | provider modules (indexer types, download clients, metadata, subtitle providers) | `integration:qbittorrent` |

### 7.2 Ledger format

`parity/generate` (a CLI in this workspace) reads `../mydia` at a given commit and writes the inventory. Each entry is written into the owning slice's `PARITY.toml`:

```toml
[meta]
tracked_mydia_commit = "870a9ecb0"

[[entry]]
id = "route:GET /api/v1/indexers"
status = "verified"          # todo | wip | ported | verified | dropped
evidence = ["indexers::api::tests::lists_indexers_like_elixir"]
notes = ""

[[entry]]
id = "page:/admin/indexers"
status = "todo"
```

- `ported`: the code exists.
- `verified`: at least one named test passes that shows parity (§8).
- `dropped`: not ported; `notes` gives the reason.

### 7.3 Enforcement

CI fails when:

- the inventory generated from the tracked mydia commit has entries missing from the ledger, or ledger entries that no longer exist in mydia;
- an entry is `verified` but names no test, or names a test that does not exist or fails;
- an entry is `dropped` without a reason.

`parity/report` produces a per-slice and per-surface summary (counts and percentage verified) as markdown, committed to `docs/plan/parity.md`.

### 7.4 Following mydia

Moving to a newer mydia commit is a deliberate change: update `tracked_mydia_commit`, regenerate, and commit the diff. New or changed surfaces appear as `todo`; removed ones disappear. This is how evolving surfaces, the player GraphQL in particular, stay in step.

### 7.5 Roadmap

`docs/plan/roadmap.md` lists the phases (§9), the slices and pages in each, and what is in progress. It links to the parity report for numbers rather than duplicating them.

## 8. Testing and verification

- **Both backends, always.** Every slice's tests run against SQLite and Postgres. `kernel/db` provides a harness that gives each test a freshly migrated database on either backend. In CI, Postgres runs as a service; locally, through the per-worktree Postgres in the Nix dev shell.
- **Kinds of evidence:**

| Kind | Checks | How |
|---|---|---|
| Contract | Shape: SDLs, route list, DB schema | Automated diffs against the Elixir source and against databases migrated by Elixir, on both backends. Runs on every change. |
| Behaviour | What each surface does | Rust tests in each slice, written from the matching Elixir tests. Behaviour is ported, not test structure. |
| Integration | Indexers, download clients, metadata-relay, subtitle providers | Tests against recorded HTTP responses, reusing the Elixir suite's Bypass fixtures where they exist. |
| Differential | Same request, same answer | Both servers run on copies of the same database; recorded REST and GraphQL requests are replayed against each and the normalized responses diffed. Covers `/api/v1` from Phase 1 and the player GraphQL from Phase 2. |
| UI | SPA pages do what LiveView pages do | Playwright end-to-end tests per page, plus side-by-side screenshots reviewed by hand. The one manual step. |

- **Observability:** `tracing` throughout. Log and metric names follow Elixir's where operators depend on them (the parity inventory lists exported metrics).

## 9. Phases

Each phase ends with a milestone that can be run against a copy of a real install. Within a phase, slices are independent and can be worked on in parallel. Each slice's SPA pages are ported in the same phase as its backend.

### Phase 0: Foundation

- Workspace, kernel crates, the `Feature` trait, the server binary.
- Decide the jobs implementation (`apalis` or in-house).
- Baseline schema on both backends; generated entities; adoption of existing databases; the two-backend test harness; dialect helpers.
- Parity generator, `PARITY.toml` per slice, report, CI enforcement; slice map finalized.
- SPA skeleton: shell, routing, theming, generated API client, embedded in the binary. (The login flow arrives with `accounts` in Phase 1.)
- Kernel crates are built to what Phase 0 needs: `net`, typed IDs and pagination arrive with their first consumer; GraphQL arrives with the first slice that serves the player.
- Shared crates copied in.
- **Exit:** the binary starts against an existing Elixir database on SQLite and Postgres; the parity report lists every surface, all `todo`.

### Phase 1: Web UI on a real library (M1)

- `accounts`: login, sessions, user management, API keys.
- `library` (read): browsing, media detail, episodes, files; basic edits.
- `settings`: library paths, users, general config.
- `system`: admin dashboard, status page.
- Events and activity feed over SSE.
- **Exit:** on a copy of a real install, on both backends, an admin logs in to the SPA, browses the whole library and manages users and library paths. Those pages and routes are `verified`; differential replay runs for `/api/v1`.

### Phase 2: Player-ready

- `streaming`: direct play, HLS, remux, candidates, trickplay, offline downloads, playback progress.
- `subtitles`: serving.
- `remote_access`: device pairing, p2p.
- Player GraphQL for these slices; the Flutter web build at `/player`.
- **Exit:** the unchanged Flutter player (native and web) works against mydia-rs; player GraphQL and player routes are `verified`.

### Phase 3: Library management

- `library` (management): scanning, import, organization, duplicates, trash.
- `metadata`, `collections` (including smart spaces), `subtitles` (providers, sync), `library_api`.
- **Exit:** a library can be fully managed without automation.

### Phase 4: Automation

- `quality`, `indexers` (including the Cardigann WASM guest), `downloads`, `import_lists`, `requests`, `vpn`.
- **Exit:** request → search → grab → download → import works end to end.

### Phase 5: Extensibility and operations

- `plugins` (wasmtime; existing WASM plugins and the plugin SDK ABI keep working), `media_servers`, the rest of `system`, OIDC, WebAuthn, TOTP, remaining settings and admin pages.
- **Exit:** every ledger entry is `verified` or `dropped`.

### Phase 6: Cutover

- One Docker image for both databases; an upgrade guide for existing installs; a beta period alongside Elixir; merge into the main mydia repository.

## 10. Open items

These are deliberately deferred and are not blockers for Phase 0:

- **Jobs implementation:** settled: in-house on `oban_jobs` (`docs/decisions/0001-jobs.md`).
- **Where new player API work lands** while both servers exist: settled when the repositories merge.
- **Context-to-slice assignment** for small contexts (§3.3): finalized when the inventory generator first runs.

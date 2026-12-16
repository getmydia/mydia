# streaming

Feature slice `streaming` (package `mydia-streaming`), mounted at `/api/v1/streaming`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `playback`, `player`, `streaming`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `audio_language_preferences`, `continue_watching_dismissals`, `playback_progress`, `subtitle_language_preferences`, `transcode_jobs`.

## Public API

`StreamingFeature` implements `mydia_http::Feature`: `POST /api/v1/streaming/stream-link`, the Elixir `/api/v1/stream/...` routes (legacy, including `/{content_type}/{id}/candidates`), the GraphQL `streamingCandidates` query, and the browser routes `/player` and `/stream/{token}/{filename}` (below). `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2).

- Settings (`src/settings.rs`, returned by `settings()`): `const` defs for `streaming.max_transcode_height` (unset by default, placeholder `"no limit"`). Defaults and labels are Elixir's; read values with `Config::typed(&def)`.

## Player switch and web build (`src/player_switch.rs`, `src/player_web.rs`)

- `player_switch::enabled()` reads `ENABLE_PLAYER` once (`false`/`0` off; unset or empty on; any other value logs an error and turns the player off, where Elixir refuses to boot). `layer()` answers 404 for every player path while off: the GraphQL-shaped `PLAYER_DISABLED` JSON under `/api`, plain `Not Found` elsewhere. `is_player_path` lists the prefixes (whole segments): `/player`, `/api/graphql`, `/api/graphiql`, `/api/v1/{stream,hls,playback,download}`, `/api/v1/media/:id/thumbnails*`, `/api/player/v1`. The server applies the layer over the whole assembled router (`mydia_server::app_with_graphql`), so later routes need no gate; subtitles never depends on streaming. `set_for_test(bool)` overrides per thread (use a current-thread runtime).
- `GET /player`, `/player/`, `/player/*path`: build dir from `MYDIA_PLAYER_WEB_DIR` (read through the config env); none or no `index.html` is 404 everywhere. A regular file in the build is a public asset (as Elixir's `Plug.Static`): `cache-control: no-cache`, ETag = first 32 hex of the SHA-256, memoized by `(len, mtime)` and recomputed when the mtime is under 2 s old, `If-None-Match` 304, `.gz` sibling for `Accept-Encoding: gzip`. Everything else (and `index.html`) is the shell: needs a session (anonymous, or a bad session, is a 302 to `/auth/login?next=/player`), `no-store`, with `window.mydiaConfig` injected before `flutter_bootstrap.js`. Username, locale and a fresh token come from the kernel `SessionProfiles` hook that `accounts` registers; the token is the session cookie (else the bearer, else a fresh one). The JSON is `\u`-escaped for `<`, `>`, `&` inside the script (Elixir is not).

## Direct play and stream links (`src/direct.rs`, `src/stream_link.rs`, `src/api.rs`)

- Files come from `Library::from_state(&state).playable_file(p, FileRef)`, which applies the caller's restrictions and skips trashed files (and, for movie/episode refs, extras): a hidden file is the same 404 as a missing one. `direct::local_source` gives Elixir's answers for a file that cannot be served: S3 root 404 `Media file not available` (Phase 3), no path 500 `Media file path cannot be resolved`, not on disk 404 `Media file not found on disk`.
- `GET /api/v1/stream/{file,movie,episode}/{id}`, `/api/v1/stream/{id}` (`StreamUser`): Elixir's 404 texts per route (`Movie not found`, `No media files available for this movie`, ...). `DIRECT_PLAY` serves ranged through `mydia_media::range::respond` with `x-streaming-mode: direct`; `REMUX` is `remux::stream_watched` (below); `HLS_COPY`, `TRANSCODE` are 501 until Task 16. An absent or unknown `strategy` auto-detects: `compat::decide` against the `X-Mydia-Device-Profile` header, then one of the four (`NeedsTranscoding` is 501 for now).
- `DirectSessions` (registered in `Services` by `provide`, reaper spawned in `start`, `stop_all` in `stop`): one in-memory session per (file, user) mirrored by a `transcode_jobs` row (`type direct`, `status playing`, `resolution original`); `touch` returns `Started` for a new one (Task 17 publishes `playback.started` there), `reap` drops sessions idle `SESSION_TIMEOUT` (30 min, `config.exs`) every 30 s with their rows.
- Stream links: `StreamLink::from_config` signs with `server.secret_key_base` (none: no links, the route 404s), salt `external stream`, via `mydia_core::plug_crypto` (Phoenix.Token, so Elixir-issued links verify). `url` is the path `/stream/<token>/<display name, percent-encoded>`. `GET /stream/{token}/{filename}` verifies with no max age, reloads the user through `Authenticator::stream_link` (so new restrictions and deleted users apply at once), then `playable_file`; every failure is a bare `404 Not found`; served ranged with `cache-control: private, no-store`. It starts no direct-play session (as Elixir).

## Remux and audio selection (`src/remux.rs`, `src/hls/audio.rs`)

- `hls::audio::select(file, show_pref, device, config_default, prefer_default) -> Option<usize>` (container stream index) ports `AudioTrackSelector`: first non-empty list of show/device/config; commentary skipped; first matching preference wins, ties by default flag, channels, index; then default flag, then first. `original` is skipped (callers resolve it; the `MediaPreferences` hook already does). Task 15 reuses it.
- `remux::stream(tools, file, audio_index, transcode_audio)` / `stream_watched(.., Watch)`: ffmpeg args as `ffmpeg_remuxer.ex`; a task owns the `ManagedChild` and feeds the body through a channel, so dropping the body, 30 s without output, or a heartbeat answering `false` kills and reaps ffmpeg. The route heartbeats (first chunk, then every 30 s) through `DirectSessions::touch_kind(.., "remux")` (a `transcode_jobs` row of type `remux`, stamping `last_accessed_at`, reaped like direct sessions) and re-checks access by reloading the user (`Authenticator::stream_link`) and `playable_file`. The route passes `streaming.audio_language` through the `MediaPreferences` list only (no `prefer_default_audio_track` setting exists yet); audio is encoded to AAC when the selected stream is not AAC (none selected: copied). No `-ss`/`-t` (no seek parameter on the routes).

## Device profiles, compatibility and candidates (`src/{profile,compat,codec_string,candidates}.rs`, `src/graphql/`)

- `DeviceProfile::parse(Option<&str>)`: base64url (no padding, spare bits allowed) JSON up to 4 KB; absent or anything malformed, over the caps, or with one bad codec profile or condition is `browser_default()`, never an error. Lists are lowercased; containers match exactly, codecs by substring of the ffprobe display string (so `h264` does not match `H.264 (High)`; `h.264` does).
- `compat::decide(file, profile, can_tonemap)` ports `check_compatibility/3`; `can_tonemap` is the per-file answer (`compat::server_can_tonemap` reads `Tonemap::current()`, which stays `NONE` until the HLS work calls `Tonemap::set_current`). `compat::direct_play_supported(raw_profile, file)` is what the `MediaPreferences::direct_play_supported` hook should call.
- `candidates::for_profile(file, profile, can_tonemap)` is what both wire formats use; `build(file, decision)` has stream-copy variants always allowed, `build_with(.., hls_copy_ok)` drops `HLS_COPY` when `compat::conditions_reject`. Order is load-bearing: the player takes the first candidate.
- Codec strings are derived from the display name only (Elixir's raw `video_profile_idc`/`bit_depth` branch needs fields the analyzer never writes).
- `resolve_file` (movie, episode or file by id, with Elixir's error texts) and `preferred_audio` (asks the `MediaPreferences` hook by media item id; `[]` without a hook) are shared by REST and GraphQL. GraphQL `streamingCandidates` returns only `TRANSCODE` for a relay p2p peer.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.
- `playback_progress.watched` and `last_watched_at` are `NOT NULL` on Postgres but nullable on SQLite, so the entity has them as `Option`; always set them.

## Tests and ledger

- `tests/candidates.rs`: profile parsing, the decision and candidate lists over `PlayableFile` fixtures (no ffmpeg), the REST route, auto-detection and GraphQL (relay, SDL) over a database.
- `tests/direct.rs`: stream routes, stream links and session rows over a temp library directory with fake `Authenticator` and `LibraryPathDirectory` hooks, on both backends.
- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-streaming`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

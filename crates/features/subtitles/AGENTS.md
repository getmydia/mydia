# subtitles

Feature slice `subtitles` (package `mydia-subtitles`), mounted at `/api/v1/subtitles`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `subsync`, `subtitles`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `media_hashes`, `subtitle_provider_configs`, `subtitle_track_settings`, `subtitles`.

## Public API

`Subtitles` (service, `Subtitles::from_state`): `tracks(&PlayableFile)` (embedded from the stored stream list, ffprobe only without one, then sidecar rows), `deliver(&PlayableFile, track, Fmt)` (sidecar read and converted, or embedded extraction cached under `<tmp>/mydia-subtitles/<file>/`; the track's `subtitle_track_settings` offset applies), `format::convert`, `offset::shift`. It also implements `mydia_library::hooks::SubtitleTracks`, registered in `provide`. Also: `offsets`/`set_offset` (stored corrections, bounded to +-600000 ms), `session_vtt(file, track, dir)` (writes `dir/subs_<track>.vtt` atomically, one extraction per path) and `image_track(file, index, dir) -> ImageTrackState` (a bitmap track copied to `dir/subs_<index>.mks` in the background, single flight per path, `.failed` marker on failure; `dir` is normally `image_dir(file)` under the subtitle cache, and a sweep spawned in `start` evicts copies untouched for 7 days). Player GraphQL (`graphql.rs`): `subtitleContent`, `subtitleTrackSettings`, `setSubtitleOffset` (needs `Principal::can_edit_media`), `subtitleSearch` and `downloadSubtitle`. Legacy routes `GET /api/player/v1/subtitles/{type}/{id}[/{track}]` (`StreamUser`; the ENABLE_PLAYER gate is applied by the server). The slice depends on `library` and `mydia-media`, never on `streaming`. `SubtitlesFeature` implements `mydia_http::Feature`; its `/api/v1/subtitles` routes (`providers_api.rs`, admins) manage provider configurations. `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2).

## Providers

- `providers/`: one module per integration (`relay`, `opensubtitles`, `gestdown`, `subdl`; `archive` unzips SubDL downloads), all through `mydia_net::Client::raw`. `ProviderType` is the stored `type`; `Endpoints` holds the base URLs (real ones by default; the relay resolves `METADATA_RELAY_URL`, then `SUBTITLE_RELAY_URL`, then `https://relay.mydia.dev`).
- `provider_configs`: stored rows merged with YAML `subtitle_providers` entries (id `runtime::subtitle_provider::<name>`, read-only) and enabled-by-default built-ins with no entry of their type (id `registry::<type>`; editing or toggling one stores a row). REST never returns secrets: `has_password`/`has_api_key`; an absent field keeps its value and `""` clears it.
- `chain`: concurrent search with each config's `connection_settings.timeout` (ms, default 8 s), the `health::Health` circuit breaker (3 failures open it for 5 minutes) and dedupe by priority. `scoring` mirrors Elixir's weights over a reduced release parser. `candidate` signs results as Phoenix tokens (salt `subtitle candidate`, 15 minutes).
- `src/sidecars.rs` (`Mydia.Subtitles.Sidecars`): `parse_filename` (ISO 639-1/639-2/English language codes, `forced`, `sdh`/`cc`), `reconcile_sidecars` (through the `SubtitleTracks` hook: adopts owned `.srt`/`.ass`/`.ssa`/`.vtt` sidecars with origin/provider `sidecar`, sha256 `subtitle_hash`, `format::detect`, enqueues `SubtitleResync`; leaves matching rows, reaps vanished ones with their `subtitle_track_settings`) and the hook's `tracked_paths` / `repoint_paths` over the `subtitles` table.
- `search::SubtitleSearch` (`from_state`): `search_candidates`, `search_subtitles` (auto-download at score >= 100), `search_season`, `download` (stores `<basename>.<lang>.<fmt>` beside the media file and a row with origin `provider`; refuses an existing path or a sibling's sidecar name; enqueues `Mydia.Jobs.SubtitleResync`). `resync`: `Subtitles::resync`/`record_resync`. `jobs`: `Mydia.Jobs.SubtitleSearch` (`search`) and `Mydia.Jobs.SubtitleResync` (`subsync`) workers wired in `SubtitlesFeature::workers`.
- Tests register `Endpoints` and a fresh `Health` in `Services` (`tests/common`: every provider on a closed local port unless a test passes a mock's base URL), so no test reaches the network.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.

## Tests and ledger

- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-subtitles`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `tests/api.rs`, `tests/delivery.rs`, `tests/image_track.rs`: the player routes, the `SubtitleTracks` hook and bitmap-track copies over a synthesized file; they need ffmpeg and return early without it unless `MYDIA_REQUIRE_FFMPEG=1`. `tests/format.rs` holds the Elixir-golden format conversions; `tests/graphql.rs` the player fields and SDL; `tests/search.rs` every provider against local mock servers, the chain and the GraphQL search and download; `tests/providers_api.rs` the configuration list and REST routes.
- Ledger status: everything is `verified` except `SubtitleCandidate.score` (`ported`: reduced release parser). Deliberate deviations: embedded VTT extraction uses `-f webvtt` (Elixir's `vtt` fails), a bitmap embedded track is 415, an unknown embedded index 404.
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

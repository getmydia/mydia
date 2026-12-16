# subtitles

Feature slice `subtitles` (package `mydia-subtitles`), mounted at `/api/v1/subtitles`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `subsync`, `subtitles`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `media_hashes`, `subtitle_provider_configs`, `subtitle_track_settings`, `subtitles`.

## Public API

`Subtitles` (service, `Subtitles::from_state`): `tracks(&PlayableFile)` (embedded from the stored stream list, ffprobe only without one, then sidecar rows), `deliver(&PlayableFile, track, Fmt)` (sidecar read and converted, or embedded extraction cached under `<tmp>/mydia-subtitles/<file>/`; the track's `subtitle_track_settings` offset applies), `format::convert`, `offset::shift`. It also implements `mydia_library::hooks::SubtitleTracks`, registered in `provide`. Also: `offsets`/`set_offset` (stored corrections, bounded to +-600000 ms), `session_vtt(file, track, dir)` (writes `dir/subs_<track>.vtt` atomically, one extraction per path) and `image_track(file, index, dir) -> ImageTrackState` (a bitmap track copied to `dir/subs_<index>.mks` in the background, single flight per path, `.failed` marker on failure; `dir` is normally `image_dir(file)` under the subtitle cache, and a sweep spawned in `start` evicts copies untouched for 7 days). Player GraphQL (`graphql.rs`): `subtitleContent`, `subtitleTrackSettings`, `setSubtitleOffset` (needs `Principal::can_edit_media`), and `subtitleSearch`/`downloadSubtitle` stubs until providers land. Legacy routes `GET /api/player/v1/subtitles/{type}/{id}[/{track}]` (`StreamUser`; the ENABLE_PLAYER gate is applied by the server). The slice depends on `library` and `mydia-media`, never on `streaming`. `SubtitlesFeature` implements `mydia_http::Feature`; it has no `/api/v1/subtitles` routes. `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2).

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.

## Tests and ledger

- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres (`cargo nextest run -p mydia-subtitles`; Postgres when `MYDIA_TEST_POSTGRES_URL` is set).
- `tests/api.rs`, `tests/delivery.rs`, `tests/image_track.rs`: the player routes, the `SubtitleTracks` hook and bitmap-track copies over a synthesized file; they need ffmpeg and return early without it unless `MYDIA_REQUIRE_FFMPEG=1`. `tests/format.rs` holds the Elixir-golden format conversions; `tests/graphql.rs` the player fields and SDL.
- Ledger status: the two serving routes, `subtitleContent`, `subtitleTrackSettings`, `setSubtitleOffset` and the `subtitle_track_settings` and `subtitles` tables are `verified`. Provider search and download (`subtitleSearch`, `downloadSubtitle` and their types), the providers config, jobs, integrations, `media_hashes`, `subtitle_provider_configs` and `/admin/subtitle-providers` are Phase 3. Deliberate deviations: embedded VTT extraction uses `-f webvtt` (Elixir's `vtt` fails), a bitmap embedded track is 415, an unknown embedded index 404.
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

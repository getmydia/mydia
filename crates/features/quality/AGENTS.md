# quality

Feature slice `quality` (package `mydia-quality`), mounted at `/api/v1/quality`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `quality`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `custom_formats`, `quality_profile_custom_formats`, `quality_profiles`.
- Setting `media.default_quality_profile_id` (`settings::DEFAULT_QUALITY_PROFILE_ID`, registered with `.direct_lookup()`); boot seeds its `config_settings` row with the `Any` profile when no row exists (`maybe_seed_default_quality_profile/0`).
- Setting `quality.guide` (`settings::QUALITY_GUIDE`): the guided setup's answers and the profile they made, as JSON. Not in Elixir; written by the guide only and not listed on the general settings page.

## Public API

- `QualityFeature`: implements `mydia_http::Feature`, mounts REST routes at `/api/v1/quality`, exposes OpenAPI (`operation_id = "quality_*"`), registers `settings()`, provides `Arc<QualityService>` and `Arc<dyn QualityDirectory>` in `Services`, and in `after_start` seeds the 8 default profiles idempotently, then asks the `settings` slice's `DefaultProfileSetting` hook to store the seeded `Any` profile as `media.default_quality_profile_id` when no row exists (an existing row, empty included, is left alone).
- `QualityService` (`src/service.rs`) and `QualityDirectory` (`Services` trait): CRUD for quality profiles, custom formats (merged with the shipped built-ins: Elixir's 6 French audio tags and the 7 the guide uses, in `src/custom_formats.rs`), per-profile score assignments, default profile resolution (`effective_default_profile_id` reads the stored setting), file/release scoring, cutoff/margin and language-aware upgrade checks (with optional release-language auto-detection), and `score_release`.
- `QualityProfileUsage`: optional hook trait for `library` to report and clear `quality_profile_id` references on the profile-delete transaction.
- `hooks::DefaultProfileSetting`: hook trait for `settings` (which owns `config_settings`) to write the default profile's `config_settings` row at boot, and to store the guide (`store_guide` on the guide's transaction, then `guide_stored` reloads the config).
- `hooks::QualityLibrary`: hook trait for `library`: the files the guide compares, titles with a profile of their own, and making them all follow the default.
- Profile transfer (`src/transfer.rs`, ports `QualityProfilePresets` and `Settings.import_profile/2`): `GET /presets` lists the bundled community profiles (`src/presets.json`, Elixir's 23), `POST /presets/{id}/import` and `POST /profiles/import {url}` (JSON or YAML, `schema_version` 1) create a profile from one.
- Domain modules: `attrs` (`Attrs::from_media_file`, `Attrs::from_quality`, `HdrInfo`), `parser` (`parse_release_quality` delegating release-name extraction to the shared `mydia_release_parser`, `effective_resolution`, `quality_score`), `sources` (`CAM_TIER`, `ALL_SOURCES`, `detect`, `is_cam_tier`), `standards` (`QualityStandards`, `score_media_file`, legacy source folding), `comparator` (`score_file`, `is_below_cutoff`, `clears_margin`, `check_upgrade` with `UpgradeOptions`/`UpgradeReason` and `UpgradeVerdict::{Upgrade, LanguageUpgrade, BelowMargin, Unscorable, DropsLanguage, SameLanguage}`, `profile_limit_violation`), `languages` (`LanguageCode` equivalents/canonical/known/matches, `AudioLanguagePolicy`, `ReleaseLanguages::detect`, `FileLanguages`/`detect_file_languages`/`compare_languages`/`none_preferred`/`gap`), `custom_formats` (PCRE2 patterns: lookaround, lookbehind, backreferences, recursion/subroutine calls, `\Q..\E`, case-insensitive, Elixir's match limit), `presets`, and `QualityError` (`mydia_core::error::Classify`).
- Custom format patterns compile through `custom_formats::compile_pattern` with PCRE2 (`pcre2-sys`) configured like Elixir's `Mydia.Settings.CustomFormats.Matcher`: `[:unicode, :caseless]` without `:ucp` (UTF mode with ASCII `\d`/`\w`/`\s`/`\b`), and the `:re` match limit and recursion limit of 10,000, so lookaround, lookbehind, backreferences, recursion/subroutine calls and `\Q..\E` all work and a pathological pattern aborts as it does in Elixir. Compile errors keep Elixir's `reason at position N` message shape.
- `QualityProfilePatch.upgrade_until_score` is tri-state (`Option<Option<i32>>`): omitted keeps, `null` clears, a number sets.
- `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2).

## Guided setup (`src/guide/`)

Not in Elixir. A few answers (`GuideAnswers`) become a quality profile, with values from the TRaSH Guides (sources in the module docs). `GET`/`PUT /guide`, `GET /guide/library` and `POST /guide/preview`, all for admins; the SPA asks the questions in onboarding and on `/admin/quality`, and the profile editor moved to `/admin/quality/profiles`.

- `GuideAnswers::build()` makes the standards, custom format scores, cutoff and margin. The cutoff is never a constant: it is the score of the least file that satisfies the answers, so a change of the scoring weights moves it along.
- `matching`: how a library file differs from the answers (`GuideIssue`), with counts and examples. `suggest`: answers derived from the analyzed files, each title weighing the same however many episodes it has.
- `service::QualityGuide`: saving updates the profile it made before, or creates "My quality" (numbered when the name is taken), and makes it the default. Deleting that profile forgets the answers. `customized` is true once the profile no longer equals what the answers build.
- A file's channels come from `audio_codec_raw`, else from the channel count of its first audio stream: older analyses stored no description. The episode minimum of `size_limits` has to stay low enough for seven-minute episodes, because a release's running time is not known when it is judged.
- `QualityStandards::target_resolution` and `target_audio` are what upgrades work towards. A file short of one is always below the cutoff, and `comparator::is_better_file`/`check_upgrade` compare them (`standards::compare_targets`) before the margin, so the sweep and the import check agree and no upgrade goes back and forth.
- Saving is one transaction on the hooks' tables too (`QualityService::write_profile`, `DefaultProfileSetting::store_guide`, `QualityLibrary::follow_default_profile`); the config reload and the change event follow the commit.

Deviation from Elixir for every profile: `is_below_cutoff` is false for a file that only exceeds the profile's maximums. Its score of 0 would otherwise let any smaller release replace it.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.
- String-array columns (`TextArray`) in `custom_formats` are re-encoded for the backend in `before_save`: write them only through `ActiveModel` `insert`/`update`/`save`, and do not filter on them (see `mydia_db::types`).

## Tests and ledger

- `tests/entities.rs`: round-trips all 3 owned entities on SQLite and Postgres.
- `tests/scoring.rs`: release quality parsing, cam-tier source precision, attrs normalization, standards validation, scoring, comparator (including audio-language verdicts/reasons), release/file language detection, and custom format pattern matching.
- `tests/service.rs`: `QualityService` and `QualityDirectory` integration tests on SQLite and Postgres.
- `tests/api.rs`: `/api/v1/quality/*` REST endpoint auth, CSRF, CRUD, scores, release scoring, presets and URL import on SQLite and Postgres.
- `tests/guide.rs`: the rules each answer builds, the comparison and the suggestion; `crates/server/tests/quality_guide_api.rs` runs the routes with the real `library` and `settings` hooks.
- `web/e2e/quality.spec.ts`: Playwright e2e for the guide on `/admin/quality`, the editor on `/admin/quality/profiles` (create/score/delete) and `/admin/custom-formats` (create, live pattern test, built-in name lock, delete).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.

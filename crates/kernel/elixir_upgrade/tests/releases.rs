//! Every Elixir release's database, upgraded here and by Elixir 0.21, ends up
//! the same.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stderr,
    reason = "test helpers: a setup failure must fail the test, and a test with nothing to do says so"
)]

use std::collections::BTreeSet;
use std::path::PathBuf;

use mydia_db::harness::backends;
use mydia_db::{Backend, MigrateOutcome};
use mydia_elixir_upgrade::{Dirs, Upgrade, UpgradeError, check};
use tempfile::TempDir;

use crate::compare::{backend_name, exceptions, exceptions_for};
use crate::fixtures::{Fixture, folder};

/// A test per backend for each release, and the list of them, oldest first.
macro_rules! releases {
    ($($module:ident $release:literal: $($backend:ident)+;)+) => {
        const RELEASES: &[(&str, &[Backend])] =
            &[$(($release, &[$(releases!(@$backend)),+])),+];
        $(mod $module {
            $(#[tokio::test]
            async fn $backend() {
                super::upgrades_as_elixir_does($release, releases!(@$backend)).await;
            })+
        })+
    };
    (@sqlite) => { mydia_db::Backend::Sqlite };
    (@postgres) => { mydia_db::Backend::Postgres };
}

releases! {
    v0_14_0 "0.14.0": sqlite postgres;
    v0_15_0 "0.15.0": sqlite postgres;
    v0_16_0 "0.16.0": sqlite postgres;
    v0_17_0 "0.17.0": sqlite postgres;
    v0_18_0 "0.18.0": sqlite postgres;
    v0_19_0 "0.19.0": sqlite postgres;
    v0_20_0 "0.20.0": sqlite postgres;
}

/// The steps that have no implementation yet. Remove a version with the commit
/// that registers its step.
const UNWRITTEN: &[i64] = &[
    20_251_112_034_834, // populate_episode_air_dates_from_metadata
    20_251_124_184_927, // convert_quality_profile_rules_to_standards
    20_251_128_014_213, // add_specialized_library_types
    20_251_129_041_018, // populate_media_file_relative_paths
    20_260_322_000_000, // fix_episode_cascade_deletes
    20_260_604_120_100, // add_metadata_source_to_media_items
    20_260_628_000_000, // unify_quality_profiles
    20_260_731_120_000, // mark_existing_trashed_files_as_missing
    20_260_804_182_323, // backfill_excluded_sources
    20_260_811_105_000, // make_media_server_url_nullable
    20_260_811_173_217, // backfill_default_library_flags
    20_260_812_170_000, // backfill_plex_links_seeded_at
    20_260_813_215_500, // widen_all_varchar_columns_to_text
    20_260_815_221_245, // archive_and_drop_mba_tables
    20_260_817_143_638, // backfill_import_groups
    20_260_830_143_721, // split_import_candidates_from_media_files
    20_260_901_234_336, // fold_duplicate_media_files_and_enforce_path_uniqueness
    20_260_902_200_320, // relink_existing_multi_episode_files
    20_260_905_143_001, // backfill_usernames
    20_260_906_003_007, // drop_legacy_media_items_tmdb_inline_unique
    20_260_911_131_949, // move_remote_access_enabled_to_config_settings
    20_260_920_043_401, // move_subtitle_language_to_downloads
    20_260_922_084_004, // add_info_hash_to_release_blacklist
    20_260_929_141_207, // plugin_contract_1_5
    20_260_929_141_855, // migrate_plex_to_plugin
    20_261_012_195_307, // refresh_watch_sync_mapping_inserted_at
    20_261_013_015_421, // drop_legacy_config_settings_category_check
    20_261_017_144_407, // backfill_eac3_audio_codec
    20_261_024_164_324, // reset_default_interface_language
    20_261_025_170_251, // fold_bdrip_into_bluray_in_quality_profiles
    20_261_028_014_807, // unhide_missing_rows_with_trashed_bytes
    20_261_123_155_008, // add_minimum_availability
    20_261_210_172_735, // add_hero_to_saved_home_layouts
];

/// The only one of them that 0.20.0 lacks.
const BLOCKS_THE_NEWEST: i64 = 20_261_210_172_735;

/// Files written by a step go to the folder, removed with it.
fn dirs() -> (TempDir, Dirs) {
    let folder = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        configured: Some(folder.path().to_owned()),
        fallback: PathBuf::from("unused"),
    };
    (folder, dirs)
}

/// The comparison, or while a step the release needs has no implementation,
/// that it is refused untouched.
async fn upgrades_as_elixir_does(release: &'static str, backend: Backend) {
    if !backends().contains(&backend) {
        return;
    }
    let fixture = Fixture::read(release, backend);
    let db = fixture.load().await;
    let db = db.db();
    let start = fixture.dump(db).await;
    let lacking = Upgrade::unchecked(db).await.unwrap().unwrap();
    let unwritten: Vec<i64> = lacking
        .missing()
        .iter()
        .copied()
        .filter(|version| UNWRITTEN.contains(version))
        .collect();

    let upgrade = match check(db).await {
        Ok(upgrade) => {
            assert_eq!(unwritten, [0; 0], "written: remove from UNWRITTEN");
            upgrade.unwrap()
        }
        Err(UpgradeError::Unsupported { versions }) => {
            eprintln!("{release} on {backend:?}: not compared, no step for {versions:?}");
            assert_eq!(versions, unwritten, "UNWRITTEN is out of date");
            assert!(fixture.dump(db).await == start, "a refusal changed it");
            assert!(
                exceptions_for(release, backend).is_empty(),
                "an exception for a release that is not compared"
            );
            return;
        }
        Err(err) => panic!("{release} on {backend:?}: {err}"),
    };
    let missing = upgrade.missing().to_vec();
    let (_folder, dirs) = dirs();
    assert_eq!(upgrade.run(db, &dirs).await.unwrap(), missing);

    fixture.assert_upgraded(db).await;
    let (outcome, _) = mydia_db::migrate(db, vec![]).await.unwrap();
    assert!(
        matches!(outcome, MigrateOutcome::Adopted { .. }),
        "{outcome:?}"
    );
}

/// The releases that have a fixture on `backend` and can be upgraded: the
/// oldest and the newest.
async fn supported(backend: Backend) -> BTreeSet<&'static str> {
    let releases: Vec<_> = RELEASES
        .iter()
        .filter(|(_, backends)| backends.contains(&backend))
        .map(|(release, _)| *release)
        .collect();
    let newest = *releases.last().unwrap();
    let db = Fixture::read(newest, backend).load().await;
    if let Err(err) = check(db.db()).await {
        // Holds only until that step is written, and then this finds the
        // newest release supported.
        assert!(
            matches!(&err, UpgradeError::Unsupported { versions } if versions == &[BLOCKS_THE_NEWEST]),
            "{newest} on {backend:?}: {err}"
        );
        return BTreeSet::new();
    }
    for release in releases {
        let db = Fixture::read(release, backend).load().await;
        if check(db.db()).await.is_ok() {
            return BTreeSet::from([release, newest]);
        }
    }
    unreachable!("{newest} is supported");
}

#[tokio::test]
async fn resumes_after_an_interruption() {
    for backend in backends() {
        let releases = supported(backend).await;
        if releases.is_empty() {
            eprintln!("{backend:?}: nothing to interrupt before step {BLOCKS_THE_NEWEST} exists");
        }
        for release in releases {
            let fixture = Fixture::read(release, backend);
            let db = fixture.load().await;
            let db = db.db();
            let (_folder, dirs) = dirs();
            let pending = || async { check(db).await.unwrap().unwrap() };

            let first: Upgrade = pending().await;
            let missing = first.missing().to_vec();
            let (done, rest) = missing.split_at(missing.len() / 2);
            assert!(!done.is_empty(), "{release} on {backend:?}");
            assert_eq!(first.run_before(db, &dirs, rest[0]).await.unwrap(), done);

            let second = pending().await;
            assert_eq!(second.missing(), rest, "{release} on {backend:?}");
            assert_eq!(second.run(db, &dirs).await.unwrap(), rest);
            fixture.assert_upgraded(db).await;
        }
    }
}

#[test]
fn every_fixture_has_a_test() {
    let tested: BTreeSet<String> = RELEASES
        .iter()
        .flat_map(|(release, backends)| {
            backends.iter().flat_map(move |backend| {
                let name = format!("{release}-{}", backend_name(*backend));
                [
                    format!("{name}.start.sql.gz"),
                    format!("{name}.expected.json.gz"),
                ]
            })
        })
        .collect();
    let files: BTreeSet<String> = std::fs::read_dir(folder())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(files, tested);
}

#[test]
fn every_exception_names_a_fixture() {
    for entry in exceptions() {
        assert!(
            RELEASES
                .iter()
                .any(|(release, backends)| *release == entry.release
                    && backends.iter().any(|b| backend_name(*b) == entry.backend)),
            "{entry:?}"
        );
    }
}

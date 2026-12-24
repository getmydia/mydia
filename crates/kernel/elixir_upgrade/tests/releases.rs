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
    v0_1_0 "0.1.0": sqlite;
    v0_2_0 "0.2.0": sqlite;
    v0_2_4 "0.2.4": sqlite;
    v0_2_5 "0.2.5": sqlite;
    v0_4_1 "0.4.1": sqlite;
    v0_4_2 "0.4.2": sqlite;
    v0_4_7 "0.4.7": sqlite;
    v0_5_0 "0.5.0": sqlite;
    v0_5_3 "0.5.3": sqlite;
    v0_6_0 "0.6.0": sqlite postgres;
    v0_7_3 "0.7.3": sqlite postgres;
    v0_7_4 "0.7.4": sqlite postgres;
    v0_8_0 "0.8.0": sqlite postgres;
    v0_9_0 "0.9.0": sqlite postgres;
    v0_10_0 "0.10.0": sqlite postgres;
    v0_11_0 "0.11.0": sqlite postgres;
    v0_12_0 "0.12.0": sqlite postgres;
    v0_13_0 "0.13.0": sqlite postgres;
    v0_13_1 "0.13.1": sqlite postgres;
    v0_13_2 "0.13.2": sqlite postgres;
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
];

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
    for release in releases {
        let db = Fixture::read(release, backend).load().await;
        if check(db.db()).await.is_ok() {
            return BTreeSet::from([release, newest]);
        }
    }
    panic!("{backend:?}: no release can be upgraded");
}

#[tokio::test]
async fn resumes_after_an_interruption() {
    for backend in backends() {
        for release in supported(backend).await {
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

/// `UpgradeError::Unsupported` says to start 0.14 first, so that release must
/// have run every migration this crate cannot.
#[tokio::test]
async fn release_0_14_ran_every_unwritten_step() {
    for backend in backends() {
        let db = Fixture::read("0.14.0", backend).load().await;
        let lacking = Upgrade::unchecked(db.db()).await.unwrap().unwrap();
        let unwritten = |version: &&i64| UNWRITTEN.contains(version);
        assert_eq!(
            lacking.missing().iter().find(unwritten),
            None,
            "{backend:?}"
        );
    }
}

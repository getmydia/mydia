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

/// The only migration without an implementation that 0.20.0 lacks.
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

    let upgrade = match check(db).await {
        Ok(upgrade) => upgrade.unwrap(),
        Err(UpgradeError::Unsupported { versions }) => {
            eprintln!("{release} on {backend:?}: not compared, no step for {versions:?}");
            assert!(!versions.is_empty());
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

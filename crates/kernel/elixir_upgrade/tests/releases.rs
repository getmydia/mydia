//! Every Elixir release's database, upgraded here and by Elixir 0.21, ends up
//! the same.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]

use std::collections::BTreeSet;
use std::path::PathBuf;

use mydia_db::harness::{TestDb, backends};
use mydia_db::{Backend, MigrateOutcome};
use mydia_elixir_upgrade::{Dirs, Upgrade, check};
use tempfile::TempDir;

use crate::compare::{backend_name, exceptions};
use crate::fixtures::{Fixture, columns, folder};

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

/// Files written by a step go to the folder, removed with it.
fn dirs() -> (TempDir, Dirs) {
    let folder = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        configured: Some(folder.path().to_owned()),
        volume: None,
        fallback: PathBuf::from("unused"),
    };
    (folder, dirs)
}

async fn upgrades_as_elixir_does(release: &'static str, backend: Backend) {
    if !backends().contains(&backend) {
        return;
    }
    let fixture = Fixture::read(release, backend);
    let db = fixture.load().await;
    let db = db.db();
    let upgrade = check(db).await.unwrap().unwrap();
    let missing = upgrade.missing().to_vec();
    let (_folder, dirs) = dirs();
    assert_eq!(upgrade.run(db, &dirs).await.unwrap(), missing);

    fixture.assert_upgraded(db).await;
    let (outcome, _) = mydia_db::migrate(db, vec![]).await.unwrap();
    assert!(
        matches!(outcome, MigrateOutcome::Adopted { .. }),
        "{outcome:?}"
    );
    // Also where Elixir lost one: the comparison with it cannot tell.
    let baseline = columns(TestDb::migrated(backend).await.db()).await;
    let upgraded = columns(db).await;
    let lost: Vec<_> = baseline.difference(&upgraded).collect();
    assert!(lost.is_empty(), "missing columns: {lost:?}");
}

/// The oldest and the newest release that have a fixture on `backend`.
fn oldest_and_newest(backend: Backend) -> [&'static str; 2] {
    let mut releases = RELEASES
        .iter()
        .filter(|(_, backends)| backends.contains(&backend))
        .map(|(release, _)| *release);
    let oldest = releases.next().unwrap();
    [oldest, releases.next_back().unwrap()]
}

#[tokio::test]
async fn resumes_after_an_interruption() {
    for backend in backends() {
        for release in oldest_and_newest(backend) {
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

/// `<release>-<backend>` of every test above.
fn tested() -> BTreeSet<String> {
    let names = |(release, backends): &(&str, &[Backend])| {
        let name = |backend: &Backend| format!("{release}-{}", backend_name(*backend));
        backends.iter().map(name).collect::<Vec<_>>()
    };
    RELEASES.iter().flat_map(names).collect()
}

#[test]
fn every_fixture_has_a_test() {
    let tested: BTreeSet<String> = tested()
        .iter()
        .flat_map(|name| ["start.sql.gz", "expected.json.gz"].map(|end| format!("{name}.{end}")))
        .collect();
    let files: BTreeSet<String> = std::fs::read_dir(folder())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(files, tested);
}

#[test]
fn every_exception_names_its_fixtures() {
    let tested = tested();
    for entry in exceptions() {
        assert!(!entry.fixtures.is_empty(), "{entry:?}");
        for fixture in &entry.fixtures {
            assert!(tested.contains(fixture), "{entry:?}");
        }
    }
}

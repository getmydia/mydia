//! The migration that rewrites the raw ids of `import_candidates`.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup or assertion failure must fail the test"
)]

use std::sync::Arc;

use chrono::{TimeZone as _, Utc};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_library::imports::review::CandidateFilter;
use mydia_library::{Library, LibraryError, candidate_ids};
use sea_orm::{ConnectionTrait as _, Statement};
use uuid::Uuid;

const LIBRARY: &str = "7e570000-0000-4000-8000-000000000001";
const ORDINARY: &str = "7e570000-0000-4000-8000-000000000002";
/// Not UTF-8, and one with a zero byte, where SQLite ends a text.
const RAW: [&str; 3] = [
    "f0e1d2c3-b4a5-4697-8879-6a5b4c3d2e1f",
    "0b000d2e-3f40-4152-8637-48596a7b8c9d",
    "61626364-6566-4768-a96a-6b6c6d6e6f70",
];

fn admin() -> Principal {
    Principal::new(
        Uuid::nil(),
        Role::Admin,
        Restrictions::default(),
        None,
        AuthMethod::Session,
    )
}

fn library(db: &TestDb) -> Library {
    let now = Utc.with_ymd_and_hms(2026, 9, 1, 12, 0, 0).unwrap();
    Library::new(
        db.db().clone(),
        Arc::new(FixedClock::new(now)),
        EventBus::new(16),
    )
}

/// The ids on the import page.
async fn listed(db: &TestDb) -> Result<Vec<String>, LibraryError> {
    let page = library(db)
        .list_import_candidates(&admin(), CandidateFilter::default())
        .await?;
    Ok(page.candidates.iter().map(|c| c.id.to_string()).collect())
}

/// Candidates with these ids, SQL expressions.
async fn add_candidates(db: &TestDb, ids: &[String]) {
    let at = "'2025-06-01T12:00:00Z'";
    let mut script = vec![format!(
        "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
         VALUES ('{LIBRARY}', '/media/invented', 'movies', {at}, {at})"
    )];
    script.extend(ids.iter().enumerate().map(|(n, id)| {
        format!(
            "INSERT INTO import_candidates (id, library_path_id, relative_path, anchor_key, \
             discovered_at, inserted_at, updated_at) \
             VALUES ({id}, '{LIBRARY}', 'Harbor Bells {n}.mkv', 'bells-{n}', {at}, {at}, {at})"
        )
    }));
    let script: Vec<&str> = script.iter().map(String::as_str).collect();
    execute_all(db.db(), &script).await;
}

/// Every candidate as stored.
async fn rows(db: &TestDb) -> Vec<String> {
    let conn = db.db().conn();
    let sql = match db.db().backend() {
        Backend::Sqlite => {
            "SELECT typeof(id) || ' ' || id || ' ' || relative_path || ' ' || updated_at \
             FROM import_candidates ORDER BY relative_path"
        }
        Backend::Postgres => {
            "SELECT CAST(c AS TEXT) FROM import_candidates c ORDER BY relative_path"
        }
    };
    conn.query_all_raw(Statement::from_string(conn.get_database_backend(), sql))
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get_by_index(0).unwrap())
        .collect()
}

/// Elixir's migration `20260830143721` bound the 16 bytes as text.
#[tokio::test]
async fn raw_ids_become_text() {
    let db = TestDb::migrated(Backend::Sqlite).await;
    let hex = RAW.map(|id| id.replace('-', ""));
    let mut ids: Vec<String> = hex
        .iter()
        .map(|hex| format!("CAST(X'{hex}' AS TEXT)"))
        .collect();
    let blob = "0c0d0e0f-1011-4213-9415-161718191a1b";
    ids.push(format!("X'{}'", blob.replace('-', "")));
    ids.push(format!("'{ORDINARY}'"));
    add_candidates(&db, &ids).await;
    assert!(listed(&db).await.is_err());

    mydia_db::migrate(db.db(), candidate_ids::migrations())
        .await
        .unwrap();

    let expected = [RAW[0], RAW[1], RAW[2], blob, ORDINARY];
    assert_eq!(listed(&db).await.unwrap(), expected);
    for (n, (id, row)) in expected.iter().zip(rows(&db).await).enumerate() {
        let kept = format!("text {id} Harbor Bells {n}.mkv 2025-06-01T12:00:00Z");
        assert_eq!(row, kept);
        let id = Uuid::parse_str(id).unwrap();
        let found = library(&db).get_import_candidate(&admin(), id).await;
        assert_eq!(found.unwrap().id, id);
    }
}

#[tokio::test]
async fn ordinary_ids_are_untouched() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        add_candidates(&db, &[format!("'{ORDINARY}'")]).await;
        let before = rows(&db).await;
        mydia_db::migrate(db.db(), candidate_ids::migrations())
            .await
            .unwrap();
        assert_eq!(rows(&db).await, before, "{backend:?}");
        assert_eq!(listed(&db).await.unwrap(), [ORDINARY], "{backend:?}");
    }
}

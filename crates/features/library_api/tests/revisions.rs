//! `media_item_revisions.changed_at` is written by database triggers, not by
//! Elixir: on SQLite as `YYYY-MM-DD HH:MM:SS.fff` (no `T`, millis, no `Z`).
//! The entity maps it to `UtcMicros`, which reads that format. mydia-rs must
//! not write or range-filter `changed_at` on SQLite: its own encoding
//! (`...T...Z`) does not sort with the trigger's. Order by `revision`.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use chrono::Utc;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::DbUuid;
use mydia_library_api::entities::media_item_revisions;
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, Statement};

const ITEM: &str = "3b8a7f9e-5c1d-4e2f-9a6b-7c8d9e0f1a2b";

#[tokio::test]
async fn trigger_written_changed_at_reads() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let before = Utc::now() - chrono::Duration::seconds(5);
        execute_all(
            db,
            &[&format!(
                "INSERT INTO media_items (id, type, title, inserted_at, updated_at, \
                 category_override, metadata_source_pinned) VALUES ('{ITEM}', 'movie', 't', \
                 '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z', FALSE, FALSE)"
            )],
        )
        .await;

        if backend == Backend::Sqlite {
            let conn = db.conn();
            let row = conn
                .query_one_raw(Statement::from_string(
                    conn.get_database_backend(),
                    "SELECT changed_at FROM media_item_revisions",
                ))
                .await
                .unwrap()
                .unwrap();
            let raw: String = row.try_get_by_index(0).unwrap();
            assert!(
                raw.len() == 23 && raw.as_bytes()[10] == b' ' && !raw.ends_with('Z'),
                "trigger format changed: {raw}"
            );
        }

        let item = DbUuid(uuid::Uuid::parse_str(ITEM).unwrap());
        let rev = media_item_revisions::Entity::find()
            .filter(media_item_revisions::Column::MediaItemId.eq(item))
            .one(db.conn())
            .await
            .unwrap_or_else(|e| panic!("{backend:?}: read revision: {e}"))
            .unwrap_or_else(|| panic!("{backend:?}: trigger wrote no revision"));
        assert!(!rev.deleted, "{backend:?}");
        let changed = rev.changed_at.get();
        assert!(
            changed > before && changed < Utc::now() + chrono::Duration::seconds(5),
            "{backend:?}: changed_at {changed} is not now"
        );
    }
}

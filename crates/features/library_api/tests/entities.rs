//! Every table the `library_api` slice owns round-trips through its entity on
//! every backend, against the baseline schema. Rows in other slices' tables
//! that foreign keys need are inserted with raw SQL.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test; one row per table"
)]

use chrono::NaiveDate;
use chrono::{DateTime, TimeZone as _, Utc};
use mydia_db::assert_entity_round_trip;
use mydia_db::harness::{TestDb, assert_unique_keys_are_indexes, backends};
use mydia_db::types::{DbDate, DbUuid, UtcMicros};
use mydia_library_api::entities::{library_revision_clock, media_item_revisions};
use sea_orm::{ActiveModelTrait as _, EntityTrait as _, NotSet};

fn id(text: &str) -> DbUuid {
    DbUuid(uuid::Uuid::parse_str(text).unwrap())
}

fn at(micros: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 8, 18, 21, 1, 36).unwrap() + chrono::Duration::microseconds(micros)
}

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 8, 18).unwrap()
}

#[tokio::test]
async fn entities_load_from_baseline() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        assert_entity_round_trip!(
            db,
            library_revision_clock,
            1,
            library_revision_clock::Model {
                id: 1,
                last_processed_date: DbDate(day()),
            }
        );
        assert_unique_keys_are_indexes(db, library_revision_clock::Entity).await;
        // `changed_at` belongs to the column default and the library
        // triggers; mydia-rs never writes it (AGENTS.md), so it stays unset.
        let mut active = media_item_revisions::ActiveModel::from(media_item_revisions::Model {
            revision: 1,
            media_item_id: id("3a2aaacd-8b4a-54a9-b4f3-1fd9d462aad5"),
            deleted: true,
            changed_at: UtcMicros::new(at(0)),
        })
        .reset_all();
        active.changed_at = NotSet;
        let inserted = active.insert(db.conn()).await.unwrap();
        let read = media_item_revisions::Entity::find_by_id(1)
            .one(db.conn())
            .await
            .unwrap();
        assert_eq!(read, Some(inserted.clone()), "{backend:?}");
        assert_eq!(inserted.revision, 1, "{backend:?}");
        assert_unique_keys_are_indexes(db, media_item_revisions::Entity).await;
    }
}

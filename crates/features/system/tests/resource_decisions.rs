//! `System::resource_decisions`: filtering by resource type, id chunk and
//! event type, newest-first order and the returned fields on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::sync::Arc;

use chrono::{DateTime, TimeZone as _, Utc};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_system::entities::events;
use mydia_system::{ResourceDecision, System};
use sea_orm::ActiveModelTrait as _;
use serde_json::{Value, json};
use uuid::Uuid;

const DECISION_TYPES: [&str; 2] = ["media_item.updated", "media_item.monitoring_changed"];

fn at(h: u32, m: u32, s: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2027, 1, 15, h, m, s).unwrap()
}

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

struct Row<'a> {
    id: Uuid,
    kind: &'a str,
    resource_type: Option<&'a str>,
    resource_id: Option<Uuid>,
    metadata: Option<&'a str>,
    at: DateTime<Utc>,
}

impl Row<'_> {
    async fn insert(self, db: &Db) {
        events::ActiveModel {
            id: sea_orm::Set(DbUuid(self.id)),
            category: sea_orm::Set("media".to_owned()),
            r#type: sea_orm::Set(self.kind.to_owned()),
            actor_type: sea_orm::Set(None),
            actor_id: sea_orm::Set(None),
            resource_type: sea_orm::Set(self.resource_type.map(str::to_owned)),
            resource_id: sea_orm::Set(self.resource_id.map(DbUuid)),
            severity: sea_orm::Set("info".to_owned()),
            metadata: sea_orm::Set(self.metadata.map(str::to_owned)),
            inserted_at: sea_orm::Set(UtcSeconds::new(self.at)),
        }
        .insert(db.conn())
        .await
        .unwrap();
    }
}

fn row<'a>(
    id: Uuid,
    kind: &'a str,
    resource_id: Uuid,
    metadata: Option<&'a str>,
    at: DateTime<Utc>,
) -> Row<'a> {
    Row {
        id,
        kind,
        resource_type: Some("media_item"),
        resource_id: Some(resource_id),
        metadata,
        at,
    }
}

fn decision(resource_id: Uuid, kind: &str, metadata: Option<Value>) -> ResourceDecision {
    ResourceDecision {
        resource_id,
        kind: kind.to_owned(),
        metadata,
    }
}

#[tokio::test]
async fn resource_decisions_filters_orders_and_returns_fields() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let item_a = id(1);
        let item_b = id(2);
        let item_c = id(3);

        // item_a: two decision events, newest first.
        row(
            id(101),
            "media_item.updated",
            item_a,
            Some(r#"{"reason":"Monitoring disabled"}"#),
            at(10, 0, 0),
        )
        .insert(db)
        .await;
        row(
            id(102),
            "media_item.monitoring_changed",
            item_a,
            Some(r#"{"monitored":false}"#),
            at(10, 5, 0),
        )
        .insert(db)
        .await;

        // item_b: an older decision with no metadata; a non-decision event
        // type (excluded by type) and another resource type sharing its id
        // (excluded by resource_type), both newer than its decision.
        row(id(103), "media_item.updated", item_b, None, at(9, 59, 0))
            .insert(db)
            .await;
        row(
            id(104),
            "media_item.updated",
            item_b,
            Some(r#"{"reason":"Monitoring enabled"}"#),
            at(10, 1, 0),
        )
        .insert(db)
        .await;
        Row {
            id: id(105),
            kind: "media_item.added",
            resource_type: Some("media_item"),
            resource_id: Some(item_b),
            metadata: Some(r#"{"title":"Added"}"#),
            at: at(10, 10, 0),
        }
        .insert(db)
        .await;
        Row {
            id: id(106),
            kind: "media_item.monitoring_changed",
            resource_type: Some("media_file"),
            resource_id: Some(item_b),
            metadata: Some(r#"{"monitored":true}"#),
            at: at(10, 20, 0),
        }
        .insert(db)
        .await;

        // item_c is not in the requested chunk.
        row(
            id(107),
            "media_item.updated",
            item_c,
            Some(r#"{"reason":"Monitoring disabled"}"#),
            at(10, 30, 0),
        )
        .insert(db)
        .await;

        let system = System::new(db.clone(), Arc::new(FixedClock::new(at(11, 0, 0))));
        let got = system
            .resource_decisions("media_item", &[item_a, item_b], &DECISION_TYPES)
            .await
            .unwrap();
        assert_eq!(
            got,
            [
                decision(
                    item_a,
                    "media_item.monitoring_changed",
                    Some(json!({"monitored": false}))
                ),
                decision(
                    item_b,
                    "media_item.updated",
                    Some(json!({"reason": "Monitoring enabled"}))
                ),
                decision(
                    item_a,
                    "media_item.updated",
                    Some(json!({"reason": "Monitoring disabled"}))
                ),
                decision(item_b, "media_item.updated", None),
            ],
            "{backend:?}"
        );

        // Only the requested chunk is read.
        let only_b = system
            .resource_decisions("media_item", &[item_b], &DECISION_TYPES)
            .await
            .unwrap();
        assert_eq!(
            only_b,
            [
                decision(
                    item_b,
                    "media_item.updated",
                    Some(json!({"reason": "Monitoring enabled"}))
                ),
                decision(item_b, "media_item.updated", None),
            ],
            "{backend:?}"
        );

        // An empty chunk or type list reads nothing.
        assert!(
            system
                .resource_decisions("media_item", &[], &DECISION_TYPES)
                .await
                .unwrap()
                .is_empty(),
            "{backend:?}"
        );
        assert!(
            system
                .resource_decisions("media_item", &[item_a], &[])
                .await
                .unwrap()
                .is_empty(),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn resource_decisions_orders_same_second_rows_by_id_desc() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let item = id(7);
        row(
            id(10),
            "media_item.updated",
            item,
            Some(r#"{"n":10}"#),
            at(10, 0, 0),
        )
        .insert(db)
        .await;
        row(
            id(20),
            "media_item.updated",
            item,
            Some(r#"{"n":20}"#),
            at(10, 0, 0),
        )
        .insert(db)
        .await;

        let system = System::new(db.clone(), Arc::new(FixedClock::new(at(11, 0, 0))));
        let got = system
            .resource_decisions("media_item", &[item], &DECISION_TYPES)
            .await
            .unwrap();
        assert_eq!(
            got,
            [
                decision(item, "media_item.updated", Some(json!({"n": 20}))),
                decision(item, "media_item.updated", Some(json!({"n": 10}))),
            ],
            "{backend:?}"
        );
    }
}

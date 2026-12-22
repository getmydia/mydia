//! The activity recorder (`ActivityRecord` to `events` rows, then
//! `ActivityCreated`) and the feed (`System::activity`) on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeZone as _, Utc};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_db::{Backend, Db, DbError};
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_events::{Audience, EventBus};
use mydia_system::entities::events;
use mydia_system::{
    ActivityCategory, ActivityCreated, ActivityQuery, DatePreset, System, recorder,
};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, ConnectionTrait as _, EntityTrait as _,
    PaginatorTrait as _, QueryFilter as _, Set, Statement,
};
use serde_json::json;
use uuid::Uuid;

fn principal(role: Role, tz: Option<&str>) -> Principal {
    Principal::new(
        Uuid::new_v4(),
        role,
        Restrictions::default(),
        tz.map(str::to_owned),
        AuthMethod::Session,
    )
}

/// The category Elixir records `kind` under.
fn category_for(kind: &str) -> &'static str {
    match kind.split('.').next().unwrap() {
        "media_item" | "media_file" => "media",
        "download" => "downloads",
        "media_request" => "requests",
        "playback" => "playback",
        "search" => "search",
        "plugin" => "plugin",
        _ => "system",
    }
}

fn record(kind: &str) -> ActivityRecord {
    ActivityRecord {
        category: category_for(kind).to_owned(),
        kind: kind.to_owned(),
        actor_type: Some("user".to_owned()),
        actor_id: Some("8d2b3c1e-6f7a-4b8c-9d0e-1f2a3b4c5d6e".to_owned()),
        resource_type: Some("media_item".to_owned()),
        resource_id: Some(Uuid::parse_str("b0f2d6e3-12c0-4d6a-8a51-0c6a1c1d2e3f").unwrap()),
        severity: Severity::Info,
        metadata: json!({"title": "Dune", "changes": {"monitored": {"old": true, "new": false}}}),
    }
}

/// One `events` row, written directly.
struct Row<'a> {
    category: &'a str,
    kind: &'a str,
    actor: Option<(&'a str, &'a str)>,
    severity: &'a str,
    at: DateTime<Utc>,
}

impl<'a> Row<'a> {
    fn new(kind: &'a str, at: DateTime<Utc>) -> Self {
        Row {
            category: category_for(kind),
            kind,
            actor: None,
            severity: "info",
            at,
        }
    }

    async fn insert(self, db: &Db) -> Uuid {
        let id = Uuid::new_v4();
        events::ActiveModel {
            id: Set(DbUuid(id)),
            category: Set(self.category.to_owned()),
            r#type: Set(self.kind.to_owned()),
            actor_type: Set(self.actor.map(|(t, _)| t.to_owned())),
            actor_id: Set(self.actor.map(|(_, i)| i.to_owned())),
            resource_type: Set(None),
            resource_id: Set(None),
            severity: Set(self.severity.to_owned()),
            metadata: Set(Some("{}".to_owned())),
            inserted_at: Set(UtcSeconds::new(self.at)),
        }
        .insert(db.conn())
        .await
        .unwrap();
        id
    }
}

fn at(h: u32, m: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2027, 1, 15, h, m, 0).unwrap()
}

async fn next_created(
    rx: &mut tokio::sync::broadcast::Receiver<ActivityCreated>,
) -> ActivityCreated {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("ActivityCreated within 5 s")
        .unwrap()
}

#[tokio::test]
async fn recorder_persists_records_with_elixir_encoding() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        let now = Utc.with_ymd_and_hms(2026, 8, 18, 21, 1, 36).unwrap()
            + chrono::Duration::milliseconds(789);
        let bus = EventBus::new(64);
        let _recorder = recorder::spawn(db.clone(), bus.clone(), Arc::new(FixedClock::new(now)));
        let mut created = bus.subscribe::<ActivityCreated>();
        let mut all = bus.subscribe_all();

        bus.publish(record("media_item.updated"));
        let event = next_created(&mut created).await.event;

        let row = db
            .conn()
            .query_one_raw(Statement::from_string(
                db.conn().get_database_backend(),
                "SELECT id, metadata, CAST(inserted_at AS TEXT), severity, actor_type, \
                 CAST(resource_id AS TEXT) FROM events",
            ))
            .await
            .unwrap()
            .unwrap();
        let id: String = row
            .try_get_by_index(0)
            .unwrap_or_else(|_| row.try_get_by_index::<Uuid>(0).unwrap().to_string());
        let metadata: String = row.try_get_by_index(1).unwrap();
        let inserted_at: String = row.try_get_by_index(2).unwrap();
        assert_eq!(id, event.id.to_string(), "{backend:?}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&metadata).unwrap(),
            json!({"title": "Dune", "changes": {"monitored": {"old": true, "new": false}}}),
        );
        assert!(!metadata.contains(": "), "compact JSON: {metadata}");
        match backend {
            Backend::Sqlite => assert_eq!(inserted_at, "2026-08-18T21:01:36Z"),
            Backend::Postgres => assert_eq!(inserted_at, "2026-08-18 21:01:36"),
        }
        assert_eq!(row.try_get_by_index::<String>(3).unwrap(), "info");
        assert_eq!(row.try_get_by_index::<String>(4).unwrap(), "user");
        assert_eq!(
            row.try_get_by_index::<String>(5).unwrap(),
            "b0f2d6e3-12c0-4d6a-8a51-0c6a1c1d2e3f"
        );

        assert_eq!(event.kind, "media_item.updated");
        assert_eq!(event.actor_label, "User");
        assert_eq!(event.inserted_at, now - chrono::Duration::milliseconds(789));
        assert_eq!(event.metadata["title"], "Dune");

        // The record itself is never pushed; the created event is, to readonly and up.
        let mut topics = vec![];
        while let Ok(envelope) = all.try_recv() {
            topics.push((envelope.topic, envelope.audience));
        }
        assert_eq!(
            topics,
            [
                ("activity.record", Audience::Nobody),
                ("activity.created", Audience::MinRole(Role::Readonly)),
            ],
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn created_event_audience_follows_visibility() {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let bus = EventBus::new(64);
    let _recorder = recorder::spawn(
        test_db.db().clone(),
        bus.clone(),
        Arc::new(FixedClock::new(at(8, 0))),
    );
    let mut all = bus.subscribe_all();
    let mut created = bus.subscribe::<ActivityCreated>();
    let actor = Uuid::parse_str("8d2b3c1e-6f7a-4b8c-9d0e-1f2a3b4c5d6e").unwrap();
    let mut job = record("playback.started");
    job.actor_type = Some("job".to_owned());
    for r in [
        record("media_item.added"),
        record("playback.finished"),
        job,
        record("download.completed"),
    ] {
        bus.publish(r);
    }
    for _ in 0..4 {
        next_created(&mut created).await;
    }
    let mut audiences = vec![];
    while let Ok(envelope) = all.try_recv() {
        if envelope.topic == "activity.created" {
            audiences.push(envelope.audience);
        }
    }
    assert_eq!(
        audiences,
        [
            Audience::Everyone,
            Audience::UserOrMinRole(actor, Role::Readonly),
            Audience::MinRole(Role::Readonly),
            Audience::MinRole(Role::Readonly),
        ]
    );
}

#[tokio::test]
async fn invalid_record_type_is_dropped() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        let bus = EventBus::new(64);
        let _recorder =
            recorder::spawn(db.clone(), bus.clone(), Arc::new(FixedClock::new(at(8, 0))));
        let mut created = bus.subscribe::<ActivityCreated>();

        let mut no_actor_id = record("media_item.updated");
        no_actor_id.actor_id = None;
        let mut bad_category = record("media_item.updated");
        bad_category.category = "Media".to_owned();
        let mut bad_actor_type = record("media_item.updated");
        bad_actor_type.actor_type = Some("robot".to_owned());
        for bad in [
            record("media_item.exploded"),
            record("media_item"),
            record("Media_item.added"),
            no_actor_id,
            bad_category,
            bad_actor_type,
        ] {
            bus.publish(bad);
        }
        bus.publish(record("media_item.added"));

        assert_eq!(
            next_created(&mut created).await.event.kind,
            "media_item.added"
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(created.try_recv().is_err(), "{backend:?}");
        assert_eq!(events::Entity::find().count(db.conn()).await.unwrap(), 1);
    }
}

/// A batch is written at 100 records, or 200 ms after its first record.
#[tokio::test]
async fn recorder_flushes_at_100_rows_or_after_200_ms() {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let db = test_db.db().clone();
    let bus = EventBus::new(512);
    let _recorder = recorder::spawn(db.clone(), bus.clone(), Arc::new(FixedClock::new(at(8, 0))));
    let mut created = bus.subscribe::<ActivityCreated>();
    let count = || async { events::Entity::find().count(db.conn()).await.unwrap() };

    // A lone record waits for the timer.
    let started = std::time::Instant::now();
    bus.publish(record("download.completed"));
    next_created(&mut created).await;
    assert!(
        started.elapsed() >= Duration::from_millis(190),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(count().await, 1);

    // A burst is stored 100 rows per insert: when the first row of the full
    // batch is announced, all 100 are stored and the other 50 still wait.
    for _ in 0..150 {
        bus.publish(record("download.completed"));
    }
    next_created(&mut created).await;
    assert_eq!(count().await, 101);
    for _ in 1..150 {
        next_created(&mut created).await;
    }
    assert_eq!(count().await, 151);
}

/// Holds the `events` write lock (SQLite: an immediate transaction; Postgres:
/// an exclusive table lock) until the returned sender fires or drops.
async fn hold_events_lock(db: &Db) -> tokio::sync::oneshot::Sender<()> {
    let (release, released) = tokio::sync::oneshot::channel::<()>();
    let (locked, is_locked) = tokio::sync::oneshot::channel::<()>();
    let db = db.clone();
    tokio::spawn(async move {
        let backend = db.backend();
        db.write_txn(move |txn| {
            Box::pin(async move {
                if backend == Backend::Postgres {
                    txn.execute_unprepared("LOCK TABLE events IN EXCLUSIVE MODE")
                        .await?;
                }
                let _ = locked.send(());
                let _ = released.await;
                Ok(())
            })
        })
        .await
        .unwrap();
    });
    is_locked.await.unwrap();
    release
}

/// A burst far larger than a bus channel, published while inserts are
/// stalled on a lock, is stored in full once the lock is released: the
/// recorder keeps draining the bus while a batch waits on the database.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recorder_keeps_every_record_of_a_burst_while_inserts_are_slow() {
    const BURST: u64 = 3000;
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        // The server's bus capacity.
        let bus = EventBus::new(1024);
        let _recorder =
            recorder::spawn(db.clone(), bus.clone(), Arc::new(FixedClock::new(at(8, 0))));
        let release = hold_events_lock(&db).await;
        for _ in 0..BURST {
            bus.publish(record("media_item.monitoring_changed"));
        }
        // Let the first batch reach the lock and the rest pile up.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let _ = release.send(());
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let stored = events::Entity::find().count(db.conn()).await.unwrap();
            if stored == BURST {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{backend:?}: {stored} of {BURST} stored"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// Beyond 5000 waiting records the oldest are dropped (Elixir's
/// `@max_buffer`): with inserts stalled, the batch already taken (the first
/// 100) and the newest 5000 are stored; the bus itself never lags.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recorder_drops_the_oldest_beyond_5000_pending() {
    const TOTAL: u64 = 20_000;
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let db = test_db.db().clone();
    let bus = EventBus::new(1024);
    let _recorder = recorder::spawn(db.clone(), bus.clone(), Arc::new(FixedClock::new(at(8, 0))));
    let release = hold_events_lock(&db).await;
    for chunk in 0..TOTAL / 1000 {
        for n in chunk * 1000..(chunk + 1) * 1000 {
            let mut r = record("download.completed");
            r.metadata = json!({"n": n});
            bus.publish(r);
        }
        // Far less than the channel holds; give the reader time to drain.
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _ = release.send(());
    let expected = 100 + 5000;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let stored = events::Entity::find().count(db.conn()).await.unwrap();
        if stored == expected {
            break;
        }
        assert!(stored < expected, "{stored} stored");
        assert!(std::time::Instant::now() < deadline, "{stored} stored");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut ns: Vec<u64> = events::Entity::find()
        .all(db.conn())
        .await
        .unwrap()
        .into_iter()
        .map(|row| {
            let meta: serde_json::Value =
                serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
            meta["n"].as_u64().unwrap()
        })
        .collect();
    ns.sort_unstable();
    let want: Vec<u64> = (0..100).chain(TOTAL - 5000..TOTAL).collect();
    assert_eq!(ns, want);
}

/// Shutdown stores what is still waiting for the 200 ms timer (Elixir's
/// `terminate/2` flush), including records still in the channel.
#[tokio::test]
async fn recorder_shutdown_stores_pending_records() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        let bus = EventBus::new(1024);
        let recorder =
            recorder::spawn(db.clone(), bus.clone(), Arc::new(FixedClock::new(at(8, 0))));
        for _ in 0..250 {
            bus.publish(record("download.completed"));
        }
        tokio::time::timeout(Duration::from_secs(5), recorder.shutdown())
            .await
            .expect("shutdown within 5 s");
        assert_eq!(
            events::Entity::find().count(db.conn()).await.unwrap(),
            250,
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn activity_pagination_has_more() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        let mut ids = vec![];
        for i in 0..51 {
            ids.push(Row::new("media_item.added", at(1, i)).insert(&db).await);
        }
        // Never in the feed.
        Row::new("plugin.http_request", at(2, 0)).insert(&db).await;
        Row::new("smart_space.run", at(2, 1)).insert(&db).await;

        let system = System::new(db.clone(), Arc::new(FixedClock::new(at(9, 0))));
        let admin = principal(Role::Admin, None);
        let first = system
            .activity(&admin, ActivityQuery::default())
            .await
            .unwrap();
        assert_eq!(first.items.len(), 50, "{backend:?}");
        assert!(first.has_more);
        assert_eq!(first.items[0].id, ids[50], "newest first");
        assert_eq!(first.items[49].id, ids[1]);
        let second = system
            .activity(
                &admin,
                ActivityQuery {
                    offset: 50,
                    ..ActivityQuery::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(second.items.len(), 1);
        assert!(!second.has_more);
        assert_eq!(second.items[0].id, ids[0]);
        assert_eq!(first.categories.len(), 9);
    }
}

#[tokio::test]
async fn activity_of_one_media_item() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        let item = Uuid::new_v4();
        let mut ids = vec![];
        for (kind, resource) in [
            ("media_item", item),
            ("media_item", Uuid::new_v4()),
            ("episode", item),
        ] {
            let id = Row::new("media_item.added", at(1, 0)).insert(&db).await;
            events::Entity::update_many()
                .col_expr(events::Column::ResourceType, Expr::value(kind))
                .col_expr(events::Column::ResourceId, Expr::value(DbUuid(resource)))
                .filter(events::Column::Id.eq(DbUuid(id)))
                .exec(db.conn())
                .await
                .unwrap();
            ids.push(id);
        }
        let page = System::new(db, Arc::new(FixedClock::new(at(9, 0))))
            .activity(
                &principal(Role::Admin, None),
                ActivityQuery {
                    media_item: Some(item),
                    ..ActivityQuery::default()
                },
            )
            .await
            .unwrap();
        let shown: Vec<Uuid> = page.items.iter().map(|e| e.id).collect();
        assert_eq!(shown, vec![ids[0]], "{backend:?}");
    }
}

#[tokio::test]
async fn activity_orders_same_second_rows_by_id_desc() {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let db = test_db.db().clone();
    let mut ids = vec![];
    for _ in 0..3 {
        ids.push(Row::new("media_item.added", at(1, 0)).insert(&db).await);
    }
    ids.sort_unstable_by_key(|id| std::cmp::Reverse(id.to_string()));
    let system = System::new(db, Arc::new(FixedClock::new(at(9, 0))));
    let page = system
        .activity(&principal(Role::User, None), ActivityQuery::default())
        .await
        .unwrap();
    let got: Vec<Uuid> = page.items.iter().map(|e| e.id).collect();
    assert_eq!(got, ids);
}

#[tokio::test]
async fn guest_sees_only_added_removed_and_own_playback() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        let guest = principal(Role::Guest, None);
        let me = guest.user_id.to_string();
        let other = Uuid::new_v4().to_string();
        let added = Row::new("media_item.added", at(1, 0)).insert(&db).await;
        let removed = Row::new("media_item.removed", at(1, 1)).insert(&db).await;
        Row::new("media_item.updated", at(1, 2)).insert(&db).await;
        Row::new("download.completed", at(1, 3)).insert(&db).await;
        let mut own = Row::new("playback.started", at(1, 4));
        own.actor = Some(("user", &me));
        let own = own.insert(&db).await;
        let mut theirs = Row::new("playback.finished", at(1, 5));
        theirs.actor = Some(("user", &other));
        theirs.insert(&db).await;
        let mut as_job = Row::new("playback.finished", at(1, 6));
        as_job.actor = Some(("job", &me));
        as_job.insert(&db).await;
        let mut progressed = Row::new("playback.progressed", at(1, 7));
        progressed.actor = Some(("user", &me));
        progressed.insert(&db).await;

        let system = System::new(db.clone(), Arc::new(FixedClock::new(at(9, 0))));
        let page = system
            .activity(&guest, ActivityQuery::default())
            .await
            .unwrap();
        let got: Vec<Uuid> = page.items.iter().map(|e| e.id).collect();
        assert_eq!(got, [own, removed, added], "{backend:?}");
        assert_eq!(
            page.categories,
            [
                ActivityCategory::All,
                ActivityCategory::Media,
                ActivityCategory::Playback
            ]
        );

        let readonly = system
            .activity(&principal(Role::Readonly, None), ActivityQuery::default())
            .await
            .unwrap();
        assert_eq!(readonly.items.len(), 8);
        assert_eq!(readonly.categories.len(), 9);
    }
}

#[tokio::test]
async fn today_filter_uses_principal_time_zone() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        // Now: 2027-01-15T08:00Z, which is 2027-01-15 00:00 in Los Angeles
        // (UTC-8) and 2027-01-15 17:00 in Tokyo (UTC+9).
        let before_la_midnight = Row::new("media_item.added", at(7, 59)).insert(&db).await;
        let after_la_midnight = Row::new("media_item.added", at(8, 0)).insert(&db).await;
        // 2027-01-14T15:00Z is Tokyo's midnight.
        let tokyo_midnight = Row::new("media_item.added", at(0, 0) - chrono::Duration::hours(9))
            .insert(&db)
            .await;
        let tokyo_yesterday = Row::new("media_item.added", at(0, 0) - chrono::Duration::hours(10))
            .insert(&db)
            .await;
        let old = Row::new("media_item.added", at(8, 0) - chrono::Duration::days(8))
            .insert(&db)
            .await;

        let system = System::new(db.clone(), Arc::new(FixedClock::new(at(8, 0))));
        let ids = |tz: Option<&'static str>, date: DatePreset| {
            let system = system.clone();
            async move {
                system
                    .activity(
                        &principal(Role::Admin, tz),
                        ActivityQuery {
                            date,
                            ..ActivityQuery::default()
                        },
                    )
                    .await
                    .unwrap()
                    .items
                    .into_iter()
                    .map(|e| e.id)
                    .collect::<Vec<_>>()
            }
        };
        assert_eq!(
            ids(Some("America/Los_Angeles"), DatePreset::Today).await,
            [after_la_midnight],
            "{backend:?}"
        );
        assert_eq!(
            ids(Some("Asia/Tokyo"), DatePreset::Today).await,
            [after_la_midnight, before_la_midnight, tokyo_midnight]
        );
        assert_eq!(
            ids(Some("Asia/Tokyo"), DatePreset::Yesterday).await,
            [tokyo_yesterday]
        );
        // Accounts always resolves a zone (preference, else the instance
        // `TZ`, else UTC); one that still does not parse counts as UTC.
        assert_eq!(
            ids(Some("Not/AZone"), DatePreset::Today).await,
            [after_la_midnight, before_la_midnight]
        );
        assert_eq!(
            ids(None, DatePreset::Week).await,
            [
                after_la_midnight,
                before_la_midnight,
                tokyo_midnight,
                tokyo_yesterday
            ]
        );
        assert_eq!(ids(None, DatePreset::All).await.len(), 5);
        assert_eq!(*ids(None, DatePreset::Month).await.last().unwrap(), old);
    }
}

#[tokio::test]
async fn errors_category_filters_severity() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        let mut failed = Row::new("download.failed", at(1, 0));
        failed.severity = "error";
        let failed = failed.insert(&db).await;
        let mut job_failed = Row::new("job.failed", at(1, 1));
        job_failed.severity = "error";
        let job_failed = job_failed.insert(&db).await;
        let mut stalled = Row::new("download.stalled", at(1, 2));
        stalled.severity = "warning";
        let stalled = stalled.insert(&db).await;
        let added = Row::new("media_item.added", at(1, 3)).insert(&db).await;

        let system = System::new(db.clone(), Arc::new(FixedClock::new(at(9, 0))));
        let ids = |category| {
            let system = system.clone();
            async move {
                system
                    .activity(
                        &principal(Role::User, None),
                        ActivityQuery {
                            category,
                            ..ActivityQuery::default()
                        },
                    )
                    .await
                    .unwrap()
                    .items
                    .into_iter()
                    .map(|e| e.id)
                    .collect::<Vec<_>>()
            }
        };
        assert_eq!(
            ids(ActivityCategory::Errors).await,
            [job_failed, failed],
            "{backend:?}"
        );
        assert_eq!(ids(ActivityCategory::Downloads).await, [stalled, failed]);
        assert_eq!(ids(ActivityCategory::Media).await, [added]);
        assert!(ids(ActivityCategory::Requests).await.is_empty());
    }
}

/// `System::record_activity_in` stores a row on the caller's transaction: it
/// commits and rolls back with it, encodes like the recorder, and refuses an
/// invalid record without writing anything.
#[tokio::test]
async fn record_activity_in_stores_row_in_the_callers_transaction() {
    fn to_db(error: &mydia_system::SystemError) -> DbError {
        DbError::Query(sea_orm::DbErr::Custom(error.to_string()))
    }
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        let now = Utc.with_ymd_and_hms(2026, 8, 18, 21, 1, 36).unwrap()
            + chrono::Duration::milliseconds(789);
        let system = System::new(db.clone(), Arc::new(FixedClock::new(now)));
        let rec = record("media_item.updated");
        let count = || async { events::Entity::find().count(db.conn()).await.unwrap() };

        // Invalid record: rejected, nothing written.
        let mut bad = rec.clone();
        bad.kind = "media_item.exploded".to_owned();
        let sys = system.clone();
        db.write_txn(move |txn| {
            Box::pin(async move {
                let result = sys.record_activity_in(txn, &bad).await;
                assert!(
                    matches!(result, Err(mydia_system::SystemError::Invalid(_))),
                    "{backend:?}: {result:?}"
                );
                Ok(())
            })
        })
        .await
        .unwrap();
        assert_eq!(count().await, 0, "{backend:?}");

        // Rolled back with the transaction.
        let sys = system.clone();
        let rec_txn = rec.clone();
        let rolled = db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let view = sys
                        .record_activity_in(txn, &rec_txn)
                        .await
                        .map_err(|e| to_db(&e))?;
                    assert_eq!(view.kind, "media_item.updated");
                    Err::<(), DbError>(DbError::Query(sea_orm::DbErr::Custom(
                        "forced rollback".to_owned(),
                    )))
                })
            })
            .await;
        assert!(rolled.is_err(), "{backend:?}");
        assert_eq!(count().await, 0, "{backend:?}");

        // Committed with the transaction, with the recorder's encoding.
        let sys = system.clone();
        let rec_txn = rec.clone();
        let view = db
            .write_txn(move |txn| {
                Box::pin(async move {
                    sys.record_activity_in(txn, &rec_txn)
                        .await
                        .map_err(|e| to_db(&e))
                })
            })
            .await
            .unwrap();
        let row = events::Entity::find()
            .one(db.conn())
            .await
            .unwrap()
            .unwrap();
        let expected_meta = rec.metadata.to_string();
        assert_eq!(row.id, DbUuid(view.id), "{backend:?}");
        assert_eq!(row.category, "media", "{backend:?}");
        assert_eq!(row.r#type, "media_item.updated", "{backend:?}");
        assert_eq!(row.actor_type.as_deref(), Some("user"), "{backend:?}");
        assert_eq!(
            row.actor_id.as_deref(),
            Some("8d2b3c1e-6f7a-4b8c-9d0e-1f2a3b4c5d6e"),
            "{backend:?}"
        );
        assert_eq!(
            row.resource_type.as_deref(),
            Some("media_item"),
            "{backend:?}"
        );
        assert_eq!(
            row.resource_id,
            Some(DbUuid(
                Uuid::parse_str("b0f2d6e3-12c0-4d6a-8a51-0c6a1c1d2e3f").unwrap()
            )),
            "{backend:?}"
        );
        assert_eq!(row.severity, "info", "{backend:?}");
        assert_eq!(row.metadata.as_deref(), Some(expected_meta.as_str()));
        assert!(
            !expected_meta.contains(": "),
            "compact JSON: {expected_meta}"
        );
        assert_eq!(
            row.inserted_at.get(),
            UtcSeconds::new(now).get(),
            "{backend:?}"
        );
        assert_eq!(view.kind, "media_item.updated", "{backend:?}");
        assert_eq!(view.actor_label, "User", "{backend:?}");
        assert_eq!(
            view.inserted_at,
            now - chrono::Duration::milliseconds(789),
            "{backend:?}"
        );
        assert_eq!(view.metadata["title"], "Dune", "{backend:?}");
    }
}

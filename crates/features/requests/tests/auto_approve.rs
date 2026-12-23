//! `Media.Items.create_media_item/3`'s auto-approve of pending requests on
//! add: the `library` add path calls `requests`' `RequestAutoApprover` hook.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test: a setup or assertion failure must fail the test"
)]

use std::sync::Arc;

use chrono::{DateTime, Utc};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::DbUuid;
use mydia_events::EventBus;
use mydia_library::Library;
use mydia_library::add::{AddMediaInput, AddMediaOutcome};
use mydia_requests::entities::media_requests;
use mydia_requests::{
    CreateRequestInput, LibraryRequestAutoApprover, RequestMediaType, RequestsService,
};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use uuid::Uuid;

const TS: &str = "2026-12-01T00:00:00Z";
const GUEST_ID: Uuid = Uuid::from_u128(0xB001);

fn guest() -> Principal {
    Principal::new(
        GUEST_ID,
        Role::Guest,
        Restrictions::default(),
        None,
        AuthMethod::Session,
    )
}

fn add_input(tmdb_id: i32, title: &str, actor_type: &str, actor_id: &str) -> AddMediaInput {
    AddMediaInput {
        media_type: "movie".to_owned(),
        title: title.to_owned(),
        original_title: None,
        year: Some(2020),
        tmdb_id: Some(tmdb_id),
        tvdb_id: None,
        imdb_id: None,
        metadata_json: None,
        metadata_source: None,
        monitored: true,
        quality_profile_id: None,
        library_path_id: None,
        monitor_new_seasons: None,
        episodes: Vec::new(),
        actor_type: actor_type.to_owned(),
        actor_id: actor_id.to_owned(),
    }
}

#[tokio::test]
async fn adding_a_media_item_auto_approves_matching_pending_requests() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        execute_all(
            db.db(),
            &[&format!(
                "INSERT INTO users (id, username, display_name, email, role, inserted_at, updated_at) \
                 VALUES ('{GUEST_ID}', 'alice', 'Alice', 'alice@example.test', 'guest', '{TS}', '{TS}')"
            )],
        )
        .await;
        let clock = Arc::new(FixedClock::new(
            DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
        ));
        let events = EventBus::new(64);
        let requests = RequestsService::new(db.db().clone(), clock.clone(), events.clone());

        // A pending request for the title being added, and one for another.
        let matching = requests
            .create_request(
                &guest(),
                CreateRequestInput {
                    media_type: RequestMediaType::Movie,
                    title: "Requested Movie".to_owned(),
                    original_title: None,
                    year: Some(2020),
                    tmdb_id: Some(700),
                    tvdb_id: None,
                    imdb_id: None,
                    poster_path: None,
                    requester_notes: None,
                },
            )
            .await
            .unwrap();
        let other = requests
            .create_request(
                &guest(),
                CreateRequestInput {
                    media_type: RequestMediaType::Movie,
                    title: "Other Movie".to_owned(),
                    original_title: None,
                    year: Some(2021),
                    tmdb_id: Some(701),
                    tvdb_id: None,
                    imdb_id: None,
                    poster_path: None,
                    requester_notes: None,
                },
            )
            .await
            .unwrap();

        let library = Library::new(db.db().clone(), clock.clone(), events.clone())
            .with_request_auto_approver(Arc::new(LibraryRequestAutoApprover::new(
                db.db().clone(),
                clock.clone(),
                events.clone(),
            )));
        let outcome = library
            .add_media(add_input(
                700,
                "Requested Movie",
                "user",
                &GUEST_ID.to_string(),
            ))
            .await
            .unwrap();
        let AddMediaOutcome::Created(item_id) = outcome else {
            panic!("expected the new item");
        };

        let rows = media_requests::Entity::find()
            .filter(media_requests::Column::Id.is_in(vec![DbUuid(matching.id), DbUuid(other.id)]))
            .all(db.db().conn())
            .await
            .unwrap();
        let approved = rows.iter().find(|row| row.id.0 == matching.id).unwrap();
        assert_eq!(approved.status, "approved");
        assert_eq!(approved.media_item_id.map(|id| id.0), Some(item_id));
        assert_eq!(
            approved.approved_by_id.map(|id| id.0),
            Some(GUEST_ID),
            "a user actor is the approving user (resolve_approved_by_id/1)"
        );
        let untouched = rows.iter().find(|row| row.id.0 == other.id).unwrap();
        assert_eq!(untouched.status, "pending");
        assert!(untouched.media_item_id.is_none());

        // Adding an item already in the library changes no request (the hook
        // runs on creation only; the plugins' `media_add` handles its own
        // already-in-library branch as Elixir's page write does).
        let again = library
            .add_media(add_input(
                700,
                "Requested Movie",
                "user",
                &GUEST_ID.to_string(),
            ))
            .await
            .unwrap();
        assert_eq!(again, AddMediaOutcome::AlreadyInLibrary(item_id));
    }
}

#[tokio::test]
async fn adding_without_the_hook_leaves_pending_requests_alone() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        execute_all(
            db.db(),
            &[&format!(
                "INSERT INTO users (id, username, display_name, email, role, inserted_at, updated_at) \
                 VALUES ('{GUEST_ID}', 'alice', 'Alice', 'alice@example.test', 'guest', '{TS}', '{TS}')"
            )],
        )
        .await;
        let clock = Arc::new(FixedClock::new(
            DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
        ));
        let events = EventBus::new(64);
        let requests = RequestsService::new(db.db().clone(), clock.clone(), events.clone());
        let pending = requests
            .create_request(
                &guest(),
                CreateRequestInput {
                    media_type: RequestMediaType::Movie,
                    title: "Requested Movie".to_owned(),
                    original_title: None,
                    year: Some(2020),
                    tmdb_id: Some(800),
                    tvdb_id: None,
                    imdb_id: None,
                    poster_path: None,
                    requester_notes: None,
                },
            )
            .await
            .unwrap();

        let library = Library::new(db.db().clone(), clock.clone(), events.clone());
        library
            .add_media(add_input(800, "Requested Movie", "system", "media_context"))
            .await
            .unwrap();

        let row = media_requests::Entity::find_by_id(DbUuid(pending.id))
            .one(db.db().conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, "pending");
    }
}

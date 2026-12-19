//! The Discover ignore list (`DiscoverIgnores`) on every backend.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::HashSet;

use common::{FakeRelay, service};
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_metadata::{IgnoreKey, MediaKind, Ref};
use uuid::Uuid;

const USER: &str = "d2432f96-d24d-5cfe-9a65-4aadc6736888";
const OTHER: &str = "6b1f1c8e-4a8b-4d5e-9f00-0a0b0c0d0e0f";

#[tokio::test]
async fn ignore_list_round_trips() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        execute_all(
            db.db(),
            &[
                &format!("INSERT INTO users (id, role, inserted_at, updated_at) VALUES ('{USER}', 'user', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"),
                &format!("INSERT INTO users (id, role, inserted_at, updated_at) VALUES ('{OTHER}', 'user', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"),
            ],
        )
        .await;
        let relay = FakeRelay::start().await;
        let metadata = service(&db, &relay, &[]).await;
        let user = Uuid::parse_str(USER).unwrap();
        let other = Uuid::parse_str(OTHER).unwrap();
        let movie = IgnoreKey {
            media_type: MediaKind::Movie,
            r#ref: Ref::tmdb(603),
        };
        // The same TMDB id as a show is another title.
        let show = IgnoreKey {
            media_type: MediaKind::TvShow,
            r#ref: Ref::tmdb(603),
        };
        metadata.ignore(user, movie).await.unwrap();
        metadata.ignore(user, movie).await.unwrap();
        metadata.ignore(user, show).await.unwrap();
        metadata.ignore(other, movie).await.unwrap();
        assert_eq!(
            metadata.ignored(user).await.unwrap(),
            HashSet::from([movie, show])
        );
        metadata.unignore(user, movie).await.unwrap();
        metadata.unignore(user, movie).await.unwrap();
        assert_eq!(metadata.ignored(user).await.unwrap(), HashSet::from([show]));
        assert_eq!(
            metadata.ignored(other).await.unwrap(),
            HashSet::from([movie])
        );
    }
}

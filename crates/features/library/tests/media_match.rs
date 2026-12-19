//! `POST /api/v1/media/:id/match` at the service layer (`Library::match_media`)
//! on both backends: auth, validation order, metadata update, restrictions and
//! episode refresh.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, TimeZone as _, Utc};
use common::{Fixture, Item};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_events::activity::ActivityRecord;
use mydia_library::Library;
use mydia_library::hooks::{
    CandidateMatchOutcome, LibraryPathData, MetadataFetchError, MetadataLookup, ProviderEpisode,
    ProviderMetadata,
};
use mydia_library::match_media::{MatchMediaError, MatchMediaInput};
use mydia_library::scan::OutstandingCandidate;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde_json::{Value, json};
use uuid::Uuid;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 1, 12, 0, 0).unwrap()
}

fn admin() -> Principal {
    Principal::new(
        Uuid::nil(),
        Role::Admin,
        Restrictions::default(),
        None,
        AuthMethod::Session,
    )
}

fn restricted(categories: &[&str], max_age: Option<i32>) -> Principal {
    let cats = categories.iter().map(|s| (*s).to_owned()).collect();
    Principal::new(
        Uuid::new_v4(),
        Role::User,
        Restrictions::new(Some(cats), max_age),
        None,
        AuthMethod::Session,
    )
}

#[derive(Default)]
struct LookupInner {
    calls: Vec<(String, i64, String, bool)>,
    fail: bool,
}

#[derive(Clone, Default)]
struct FakeLookup {
    inner: Arc<Mutex<LookupInner>>,
}

impl FakeLookup {
    fn fail(&self) {
        self.inner.lock().unwrap().fail = true;
    }

    fn calls(&self) -> Vec<(String, i64, String, bool)> {
        self.inner.lock().unwrap().calls.clone()
    }
}

#[async_trait]
impl MetadataLookup for FakeLookup {
    async fn fetch_by_ref(
        &self,
        provider_type: &str,
        provider_id: i64,
        media_type: &str,
        fetch_episodes: bool,
        _season_order: Option<&str>,
    ) -> Result<ProviderMetadata, MetadataFetchError> {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.calls.push((
                provider_type.to_owned(),
                provider_id,
                media_type.to_owned(),
                fetch_episodes,
            ));
            if inner.fail {
                return Err(MetadataFetchError::Unavailable("relay down".into()));
            }
        }
        match (provider_type, media_type, provider_id) {
            ("tmdb", "movie", 603) => Ok(ProviderMetadata {
                provider_type: "tmdb".into(),
                provider_id: 603,
                media_type: "movie".into(),
                title: "The Matrix".into(),
                original_title: Some("The Matrix".into()),
                year: Some(1999),
                tmdb_id: Some(603),
                tvdb_id: None,
                imdb_id: Some("tt0133093".into()),
                metadata_json: Some(
                    json!({
                        "title": "The Matrix",
                        "overview": "Neo.",
                        "release_date": "1999-03-30",
                        "genres": ["Action", "Science Fiction"],
                        "runtime": 136,
                        "status": "Released",
                        "poster_path": "/p.jpg",
                        "backdrop_path": "/b.jpg",
                        "content_rating": "R"
                    })
                    .to_string(),
                ),
                episodes: Vec::new(),
            }),
            ("tvdb", "tv_show", 81189) => Ok(ProviderMetadata {
                provider_type: "tvdb".into(),
                provider_id: 81189,
                media_type: "tv_show".into(),
                title: "Breaking Bad".into(),
                original_title: Some("Breaking Bad".into()),
                year: Some(2008),
                tmdb_id: Some(1396),
                tvdb_id: Some(81189),
                imdb_id: Some("tt0903747".into()),
                metadata_json: Some(
                    json!({
                        "title": "Breaking Bad",
                        "first_air_date": "2008-01-20",
                        "overview": "Chemistry.",
                        "genres": ["Drama"],
                        "content_rating": "TV-MA"
                    })
                    .to_string(),
                ),
                episodes: if fetch_episodes {
                    vec![
                        ProviderEpisode {
                            season_number: 1,
                            episode_number: 1,
                            title: Some("Pilot".into()),
                            air_date: None,
                            absolute_number: None,
                            provider_episode_id: Some("101".into()),
                            metadata_json: None,
                        },
                        ProviderEpisode {
                            season_number: 1,
                            episode_number: 2,
                            title: Some("Cat's in the Bag".into()),
                            air_date: None,
                            absolute_number: None,
                            provider_episode_id: Some("102".into()),
                            metadata_json: None,
                        },
                    ]
                } else {
                    Vec::new()
                },
            }),
            _ => Err(MetadataFetchError::NotFound),
        }
    }

    async fn match_candidates(
        &self,
        _library_path: &LibraryPathData,
        _candidates: &[OutstandingCandidate],
    ) -> Result<HashMap<Uuid, CandidateMatchOutcome>, String> {
        Ok(HashMap::new())
    }
}

struct Env {
    _test_db: TestDb,
    db: Db,
    bus: EventBus,
    lib: Library,
    lookup: FakeLookup,
}

async fn env(backend: mydia_db::Backend) -> Env {
    let test_db = TestDb::migrated(backend).await;
    let db = test_db.db().clone();
    let bus = EventBus::new(32);
    let lookup = FakeLookup::default();
    let lib = Library::new(db.clone(), Arc::new(FixedClock::new(now())), bus.clone())
        .with_metadata_lookup(Arc::new(lookup.clone()));
    Env {
        _test_db: test_db,
        db,
        bus,
        lib,
        lookup,
    }
}

fn input(provider_id: Value, provider_type: Option<&str>, fetch_episodes: bool) -> MatchMediaInput {
    MatchMediaInput {
        provider_id: Some(provider_id),
        provider_type: provider_type.map(|s| Value::String(s.to_owned())),
        fetch_episodes,
    }
}

#[tokio::test]
async fn validation_order_permissions_and_not_found() {
    for backend in backends() {
        let e = env(backend).await;
        let fx = Fixture::new(&e.db);
        let movie = fx.insert_movie(Item::new("Old").year(1999)).await;
        let readonly = Principal::new(
            Uuid::new_v4(),
            Role::Readonly,
            Restrictions::default(),
            None,
            AuthMethod::Session,
        );
        assert_eq!(
            e.lib
                .match_media(&readonly, &movie.to_string(), &MatchMediaInput::default())
                .await,
            Err(MatchMediaError::NotAllowed)
        );
        // Missing and empty provider_id.
        assert_eq!(
            e.lib
                .match_media(&admin(), &movie.to_string(), &MatchMediaInput::default())
                .await,
            Err(MatchMediaError::ProviderIdRequired)
        );
        assert_eq!(
            e.lib
                .match_media(&admin(), &movie.to_string(), &input(json!(""), None, true),)
                .await,
            Err(MatchMediaError::ProviderIdRequired)
        );
        // Invalid provider_type.
        assert_eq!(
            e.lib
                .match_media(
                    &admin(),
                    &movie.to_string(),
                    &input(json!("603"), Some("imdb"), true),
                )
                .await,
            Err(MatchMediaError::InvalidProviderType)
        );
        // Item lookup happens before numeric provider_id validation.
        assert_eq!(
            e.lib
                .match_media(
                    &admin(),
                    &Uuid::new_v4().to_string(),
                    &input(json!("603"), None, true),
                )
                .await,
            Err(MatchMediaError::NotFound)
        );
        for bad in [json!("abc"), json!(0), json!(-1), json!("12x")] {
            assert_eq!(
                e.lib
                    .match_media(&admin(), &movie.to_string(), &input(bad, None, true))
                    .await,
                Err(MatchMediaError::InvalidProviderId)
            );
        }
        // Malformed id is not found.
        assert_eq!(
            e.lib
                .match_media(&admin(), "not-a-uuid", &input(json!("603"), None, true))
                .await,
            Err(MatchMediaError::NotFound)
        );
        assert!(e.lookup.calls().is_empty());
    }
}

#[tokio::test]
async fn movie_match_fetches_updates_and_serializes() {
    for backend in backends() {
        let e = env(backend).await;
        let fx = Fixture::new(&e.db);
        let movie = fx
            .insert_movie(Item::new("Placeholder").year(1999).category("movie"))
            .await;
        let mut activity = e.bus.subscribe::<ActivityRecord>();
        let data = e
            .lib
            .match_media(
                &admin(),
                &movie.to_string(),
                &input(json!("603"), Some("tmdb"), true),
            )
            .await
            .unwrap();
        assert_eq!(data["title"], "The Matrix");
        assert_eq!(data["year"], 1999);
        assert_eq!(data["tmdb_id"], 603);
        assert_eq!(data["overview"], "Neo.");
        assert_eq!(data["genres"], json!(["Action", "Science Fiction"]));
        assert_eq!(data["runtime"], 136);
        assert_eq!(data["status"], "Released");
        assert_eq!(data["poster_url"], "https://image.tmdb.org/t/p/w500/p.jpg");
        assert_eq!(
            data["backdrop_url"],
            "https://image.tmdb.org/t/p/w1280/b.jpg"
        );
        assert_eq!(data["episodes"], json!([]));

        let calls = e.lookup.calls();
        assert_eq!(
            calls,
            vec![("tmdb".into(), 603, "movie".into(), false)],
            "{backend:?}"
        );
        let row = mydia_library::entities::media_items::Entity::find_by_id(
            mydia_db::types::DbUuid(movie),
        )
        .one(e.db.conn())
        .await
        .unwrap()
        .unwrap();
        assert_eq!(row.title, "The Matrix");
        assert_eq!(row.year, Some(1999));
        assert_eq!(row.tmdb_id, Some(603));
        assert_eq!(row.content_rating_age, Some(17));
        let metadata: Value = serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
        assert_eq!(metadata["content_rating"], "R");

        let record = activity.try_recv().expect("activity record");
        assert_eq!(record.kind, "media_item.updated");
        assert_eq!(record.resource_id, Some(movie));
        assert_eq!(record.metadata["reason"], "Manually matched");
        assert_eq!(record.metadata["changes"]["title"]["new"], "The Matrix");
    }
}

#[tokio::test]
async fn tv_match_refreshes_episodes_when_requested() {
    for backend in backends() {
        let e = env(backend).await;
        let fx = Fixture::new(&e.db);
        let show = fx
            .insert_show(Item::new("Old Show").year(2000).category("tv_show"))
            .await;
        let data = e
            .lib
            .match_media(
                &admin(),
                &show.to_string(),
                &input(json!("81189"), Some("tvdb"), true),
            )
            .await
            .unwrap();
        assert_eq!(data["title"], "Breaking Bad");
        assert_eq!(data["year"], 2008);
        assert_eq!(data["tvdb_id"], 81189);
        let calls = e.lookup.calls();
        assert_eq!(
            calls,
            vec![
                ("tvdb".into(), 81189, "tv_show".into(), false),
                ("tvdb".into(), 81189, "tv_show".into(), true),
            ],
            "{backend:?}"
        );
        let episodes = mydia_library::entities::episodes::Entity::find()
            .filter(
                mydia_library::entities::episodes::Column::MediaItemId
                    .eq(mydia_db::types::DbUuid(show)),
            )
            .all(e.db.conn())
            .await
            .unwrap();
        assert_eq!(episodes.len(), 2, "{backend:?}");
        assert!(episodes.iter().any(|e| e.season_number == 1
            && e.episode_number == 1
            && e.title.as_deref() == Some("Pilot")));

        // fetch_episodes false does not refresh.
        let e = env(backend).await;
        let fx = Fixture::new(&e.db);
        let show = fx.insert_show(Item::new("Old Show").year(2000)).await;
        e.lib
            .match_media(
                &admin(),
                &show.to_string(),
                &input(json!("81189"), Some("tvdb"), false),
            )
            .await
            .unwrap();
        assert_eq!(
            e.lookup.calls(),
            vec![("tvdb".into(), 81189, "tv_show".into(), false)]
        );
        assert!(
            mydia_library::entities::episodes::Entity::find()
                .filter(
                    mydia_library::entities::episodes::Column::MediaItemId
                        .eq(mydia_db::types::DbUuid(show))
                )
                .all(e.db.conn())
                .await
                .unwrap()
                .is_empty()
        );
    }
}

#[tokio::test]
async fn restricted_writes_and_fetch_failures() {
    for backend in backends() {
        let e = env(backend).await;
        let fx = Fixture::new(&e.db);
        let cartoon = fx
            .insert_movie(
                Item::new("Cartoon Original")
                    .year(2020)
                    .category("cartoon_movie")
                    .age(0),
            )
            .await;
        let p = restricted(&["cartoon_movie"], None);
        assert_eq!(
            e.lib
                .match_media(
                    &p,
                    &cartoon.to_string(),
                    &input(json!("603"), Some("tmdb"), true),
                )
                .await,
            Err(MatchMediaError::Restricted)
        );
        // Untouched.
        let row = mydia_library::entities::media_items::Entity::find_by_id(
            mydia_db::types::DbUuid(cartoon),
        )
        .one(e.db.conn())
        .await
        .unwrap()
        .unwrap();
        assert_eq!(row.category.as_deref(), Some("cartoon_movie"));
        assert_eq!(row.title, "Cartoon Original");

        // A hidden item is not found, not forbidden.
        let hidden = fx
            .insert_movie(Item::new("Hidden").year(2020).category("movie").age(18))
            .await;
        assert_eq!(
            e.lib
                .match_media(
                    &p,
                    &hidden.to_string(),
                    &input(json!("603"), Some("tmdb"), true),
                )
                .await,
            Err(MatchMediaError::NotFound)
        );

        // Age limit refuses a match whose rating exceeds it.
        let e2 = env(backend).await;
        let fx = Fixture::new(&e2.db);
        let movie = fx
            .insert_movie(Item::new("Film").year(1999).category("movie").age(0))
            .await;
        let limited = restricted(&["movie"], Some(12));
        assert_eq!(
            e2.lib
                .match_media(
                    &limited,
                    &movie.to_string(),
                    &input(json!("603"), Some("tmdb"), true),
                )
                .await,
            Err(MatchMediaError::Restricted)
        );

        // Provider failures are 422 fetch failures.
        let e3 = env(backend).await;
        let fx = Fixture::new(&e3.db);
        let movie = fx.insert_movie(Item::new("Film").year(1999)).await;
        e3.lookup.fail();
        let error = e3
            .lib
            .match_media(
                &admin(),
                &movie.to_string(),
                &input(json!("603"), Some("tmdb"), true),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, MatchMediaError::FetchFailed(ref message) if message.contains("relay down")),
            "{error:?}"
        );
    }
}

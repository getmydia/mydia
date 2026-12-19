//! TMDB add hook and auto-add worker: movie/TV creation, episodes,
//! duplicates, failures, target collection and reference fields.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use crate::common;

use common::{Env, insert_movie, movie_metadata, now, season_metadata, show_metadata};
use mydia_collections::entities::{collection_items, collections};
use mydia_db::harness::backends;
use mydia_db::types::{DbDate, DbUuid};
use mydia_import_lists::domain::{EffectiveItemStatus, ImportListItemStatus, ImportListMediaType};
use mydia_import_lists::jobs::{IMPORT_LIST_AUTO_ADD, ImportListAutoAddWorker};
use mydia_import_lists::{
    CreateImportListInput, ImportListAddContext, ImportListAddHook as _, ImportListView,
    ImportListsService,
};
use mydia_jobs::{Outcome, Worker as _};
use mydia_library::entities::{episodes, media_items};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _};
use serde_json::json;
use uuid::Uuid;

struct Targets {
    library_path: Uuid,
    quality_profile: Uuid,
    collection: Uuid,
}

async fn setup_targets(env: &Env) -> Targets {
    let user = Uuid::new_v4();
    env.exec(&format!(
        "INSERT INTO users (id, username, role, inserted_at, updated_at) \
         VALUES ('{user}', 'list-owner', 'admin', '2026-12-16T12:00:00Z', '2026-12-16T12:00:00Z')"
    ))
    .await;
    let library_path = Uuid::new_v4();
    env.exec(&format!(
        "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
         VALUES ('{library_path}', '/tmp/import-lists-movies', 'movies', '2026-12-16T12:00:00Z', '2026-12-16T12:00:00Z')"
    ))
    .await;
    let quality_profile = Uuid::new_v4();
    env.exec(&format!(
        "INSERT INTO quality_profiles (id, name, inserted_at, updated_at) \
         VALUES ('{quality_profile}', 'HD-1080p', '2026-12-16T12:00:00Z', '2026-12-16T12:00:00Z')"
    ))
    .await;
    let collection = Uuid::new_v4();
    env.exec(&format!(
        "INSERT INTO collections (id, name, type, visibility, is_system, position, sort_order, user_id, inserted_at, updated_at) \
         VALUES ('{collection}', 'Import Picks', 'manual', 'private', FALSE, 0, 'position', '{user}', '2026-12-16T12:00:00Z', '2026-12-16T12:00:00Z')"
    ))
    .await;
    Targets {
        library_path,
        quality_profile,
        collection,
    }
}

async fn create_list(
    svc: &ImportListsService,
    media_type: ImportListMediaType,
    auto_add: bool,
    monitored: bool,
    targets: Option<&Targets>,
) -> ImportListView {
    svc.create_import_list(CreateImportListInput {
        name: "List".to_owned(),
        list_type: "tmdb_trending".to_owned(),
        media_type,
        enabled: Some(true),
        sync_interval: None,
        auto_add: Some(auto_add),
        monitored: Some(monitored),
        list_url: None,
        config: None,
        quality_profile_id: targets.map(|t| t.quality_profile),
        library_path_id: targets.map(|t| t.library_path),
        target_collection_id: targets.map(|t| t.collection),
    })
    .await
    .unwrap()
}

async fn add_pending(
    svc: &ImportListsService,
    list_id: Uuid,
    tmdb_id: i32,
    title: &str,
    year: Option<i32>,
) -> Uuid {
    let (item, _) = svc
        .upsert_import_list_item(list_id, tmdb_id, title, year, None, now())
        .await
        .unwrap();
    item.id
}

#[tokio::test]
async fn auto_add_creates_movie_with_targets_and_collection() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let targets = setup_targets(&env).await;
        env.relay.stub(
            "/tmdb/movies/424242",
            movie_metadata(424_242, "Halcyon Fields"),
        );
        let svc = env.service();
        let list = create_list(
            &svc,
            ImportListMediaType::Movie,
            true,
            false,
            Some(&targets),
        )
        .await;
        let item_id = add_pending(&svc, list.id, 424_242, "Halcyon Fields", Some(2024)).await;

        let worker = ImportListAutoAddWorker::new(svc.clone());
        assert_eq!(
            worker
                .perform(&Env::job(
                    IMPORT_LIST_AUTO_ADD.name,
                    json!({"import_list_id": list.id}),
                ))
                .await,
            Outcome::Ok,
            "{backend:?}"
        );

        let item = svc.get_import_list_item(item_id).await.unwrap();
        assert_eq!(item.status, ImportListItemStatus::Added);
        assert_eq!(item.effective_status, EffectiveItemStatus::InLibrary);
        let media_id = item.media_item_id.unwrap();

        let media = media_items::Entity::find_by_id(DbUuid(media_id))
            .one(env.state.db.conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(media.r#type, "movie");
        assert_eq!(media.title, "Halcyon Fields");
        assert_eq!(media.tmdb_id, Some(424_242));
        assert_eq!(media.year, Some(2024));
        assert_eq!(media.imdb_id.as_deref(), Some("tt0133093"));
        assert_eq!(media.monitored, Some(false));
        assert_eq!(
            media.quality_profile_id,
            Some(DbUuid(targets.quality_profile))
        );
        assert_eq!(media.library_path_id, Some(DbUuid(targets.library_path)));
        assert_eq!(media.category.as_deref(), Some("movie"));
        assert_eq!(media.content_rating_age, Some(13));
        assert_eq!(media.metadata_source, None);
        assert!(!media.category_override);
        assert!(
            media
                .metadata
                .as_deref()
                .unwrap()
                .contains("Halcyon Fields")
        );

        let members = collection_items::Entity::find()
            .filter(collection_items::Column::CollectionId.eq(DbUuid(targets.collection)))
            .filter(collection_items::Column::MediaItemId.eq(DbUuid(media_id)))
            .all(env.state.db.conn())
            .await
            .unwrap();
        assert_eq!(members.len(), 1, "{backend:?}");
        assert_eq!(members[0].position, 0);
    }
}

#[tokio::test]
async fn duplicates_link_existing_and_failed_items_continue() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let _existing = insert_movie(&env, "Nebula Drift", Some(2022), Some(777)).await;
        let title_year = insert_movie(&env, "Silverback Station", Some(2019), None).await;
        env.relay.fail("/tmdb/movies/424243", 404);
        env.relay.stub(
            "/tmdb/movies/424244",
            movie_metadata(424_244, "Working Item"),
        );
        let svc = env.service();
        let list = create_list(&svc, ImportListMediaType::Movie, true, true, None).await;
        let by_tmdb = add_pending(&svc, list.id, 777, "Nebula Drift", Some(2022)).await;
        let by_title = add_pending(&svc, list.id, 9001, "Silverback Station", Some(2019)).await;
        let failing = add_pending(&svc, list.id, 424_243, "Missing Movie", Some(2024)).await;
        let working = add_pending(&svc, list.id, 424_244, "Working Item", Some(2024)).await;

        let worker = ImportListAutoAddWorker::new(svc.clone());
        assert_eq!(
            worker
                .perform(&Env::job(
                    IMPORT_LIST_AUTO_ADD.name,
                    json!({"import_list_id": list.id}),
                ))
                .await,
            Outcome::Ok,
            "{backend:?}"
        );

        let by_tmdb = svc.get_import_list_item(by_tmdb).await.unwrap();
        assert_eq!(by_tmdb.status, ImportListItemStatus::Pending);
        assert_eq!(by_tmdb.media_item_id, None);
        assert_eq!(by_tmdb.effective_status, EffectiveItemStatus::InLibrary);
        assert_eq!(env.relay.hits("/tmdb/movies/777"), 0);

        let by_title = svc.get_import_list_item(by_title).await.unwrap();
        assert_eq!(by_title.status, ImportListItemStatus::Added);
        assert_eq!(by_title.media_item_id, Some(title_year));
        assert_eq!(env.relay.hits("/tmdb/movies/9001"), 0);

        let failing = svc.get_import_list_item(failing).await.unwrap();
        assert_eq!(failing.status, ImportListItemStatus::Failed);
        assert_eq!(
            failing.skip_reason.as_deref(),
            Some("Failed to fetch metadata")
        );
        assert_eq!(failing.media_item_id, None);
        assert_eq!(env.relay.hits("/tmdb/movies/424243"), 1);

        let working = svc.get_import_list_item(working).await.unwrap();
        assert_eq!(working.status, ImportListItemStatus::Added);
        let working_media = working.media_item_id.unwrap();
        assert_eq!(env.relay.hits("/tmdb/movies/424244"), 1);
        let count = media_items::Entity::find()
            .all(env.state.db.conn())
            .await
            .unwrap()
            .len();
        assert_eq!(count, 3, "{backend:?}");
        let created = media_items::Entity::find_by_id(DbUuid(working_media))
            .one(env.state.db.conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(created.title, "Working Item");

        // A duplicate that races the pre-flight check is still linked by the
        // hook instead of inserting a second row.
        let existing_603 = insert_movie(&env, "The Matrix", Some(1999), Some(603)).await;
        env.relay
            .stub("/tmdb/movies/603", movie_metadata(603, "The Matrix"));
        let outcome = env
            .hook()
            .add_from_tmdb(&ImportListAddContext {
                import_list_id: list.id,
                tmdb_id: 603,
                media_type: ImportListMediaType::Movie,
                title: "The Matrix".to_owned(),
                year: Some(1999),
                monitored: true,
                quality_profile_id: None,
                library_path_id: None,
                target_collection_id: None,
            })
            .await
            .unwrap();
        assert!(!outcome.created);
        assert_eq!(outcome.media_item_id, existing_603);
    }
}

#[tokio::test]
async fn tv_show_creates_episodes_and_monitoring() {
    for backend in backends() {
        let env = Env::new(backend).await;
        env.relay
            .stub("/tmdb/tv/shows/1396", show_metadata(1396, "Breaking Bad"));
        env.relay.stub("/tmdb/tv/shows/1396/0", season_metadata(0));
        env.relay.stub("/tmdb/tv/shows/1396/1", season_metadata(1));
        let svc = env.service();
        let list = create_list(&svc, ImportListMediaType::TvShow, true, true, None).await;
        let item_id = add_pending(&svc, list.id, 1396, "Breaking Bad", None).await;

        let worker = ImportListAutoAddWorker::new(svc.clone());
        assert_eq!(
            worker
                .perform(&Env::job(
                    IMPORT_LIST_AUTO_ADD.name,
                    json!({"import_list_id": list.id}),
                ))
                .await,
            Outcome::Ok,
            "{backend:?}"
        );

        let item = svc.get_import_list_item(item_id).await.unwrap();
        assert_eq!(item.status, ImportListItemStatus::Added);
        let media_id = item.media_item_id.unwrap();
        let media = media_items::Entity::find_by_id(DbUuid(media_id))
            .one(env.state.db.conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(media.r#type, "tv_show");
        assert_eq!(media.title, "Breaking Bad");
        assert_eq!(media.tmdb_id, Some(1396));
        assert_eq!(media.tvdb_id, Some(81189));
        assert_eq!(media.year, Some(2020));
        assert_eq!(media.monitored, Some(true));
        assert_eq!(media.metadata_source.as_deref(), Some("tmdb"));
        assert_eq!(media.monitor_new_seasons.as_deref(), Some("all"));
        assert_eq!(media.category.as_deref(), Some("tv_show"));
        assert_eq!(media.content_rating_age, Some(14));
        assert!(media.seasons_refreshed_at.is_some());
        assert_eq!(env.relay.hits("/tmdb/tv/shows/1396"), 1);
        assert_eq!(env.relay.hits("/tmdb/tv/shows/1396/0"), 1);
        assert_eq!(env.relay.hits("/tmdb/tv/shows/1396/1"), 1);

        let rows = episodes::Entity::find()
            .filter(episodes::Column::MediaItemId.eq(DbUuid(media_id)))
            .order_by_asc(episodes::Column::SeasonNumber)
            .order_by_asc(episodes::Column::EpisodeNumber)
            .all(env.state.db.conn())
            .await
            .unwrap();
        assert_eq!(rows.len(), 3, "{backend:?}");
        assert_eq!(rows[0].season_number, 0);
        assert_eq!(rows[0].episode_number, 1);
        assert_eq!(rows[0].title.as_deref(), Some("Special"));
        assert_eq!(rows[0].monitored, Some(false));
        assert_eq!(rows[1].season_number, 1);
        assert_eq!(rows[1].episode_number, 1);
        assert_eq!(rows[1].title.as_deref(), Some("Pilot"));
        assert_eq!(rows[1].monitored, Some(true));
        assert_eq!(
            rows[1].air_date,
            Some(DbDate(chrono::NaiveDate::from_ymd_opt(2020, 1, 1).unwrap()))
        );
        assert!(rows[1].metadata.as_deref().unwrap().contains("First"));
        assert_eq!(rows[2].season_number, 1);
        assert_eq!(rows[2].episode_number, 2);
        assert_eq!(rows[2].title.as_deref(), Some("Second"));
        assert_eq!(rows[2].monitored, Some(true));
    }
}

#[tokio::test]
async fn tv_season_failure_still_adds_the_show() {
    let env = Env::new(mydia_db::Backend::Sqlite).await;
    env.relay
        .stub("/tmdb/tv/shows/1396", show_metadata(1396, "Breaking Bad"));
    env.relay.stub("/tmdb/tv/shows/1396/0", season_metadata(0));
    env.relay.fail("/tmdb/tv/shows/1396/1", 500);
    let svc = env.service();
    let list = create_list(&svc, ImportListMediaType::TvShow, true, true, None).await;
    let item_id = add_pending(&svc, list.id, 1396, "Breaking Bad", None).await;

    assert_eq!(svc.auto_add_items(list.id).await.unwrap().added, 1);
    let item = svc.get_import_list_item(item_id).await.unwrap();
    assert_eq!(item.status, ImportListItemStatus::Added);
    let media_id = item.media_item_id.unwrap();
    let media = media_items::Entity::find_by_id(DbUuid(media_id))
        .one(env.state.db.conn())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(media.seasons_refreshed_at, None);
    let rows: Vec<episodes::Model> = episodes::Entity::find()
        .filter(episodes::Column::MediaItemId.eq(DbUuid(media_id)))
        .all(env.state.db.conn())
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].season_number, 0);
}

#[tokio::test]
async fn target_collection_only_accepts_manual_collections() {
    let env = Env::new(mydia_db::Backend::Sqlite).await;
    let targets = setup_targets(&env).await;
    env.exec(&format!(
        "UPDATE collections SET type = 'smart' WHERE id = '{}'",
        targets.collection
    ))
    .await;
    env.relay.stub(
        "/tmdb/movies/424242",
        movie_metadata(424_242, "Halcyon Fields"),
    );
    let svc = env.service();
    let list = create_list(&svc, ImportListMediaType::Movie, true, true, Some(&targets)).await;
    let item_id = add_pending(&svc, list.id, 424_242, "Halcyon Fields", Some(2024)).await;
    assert_eq!(svc.auto_add_items(list.id).await.unwrap().added, 1);
    let item = svc.get_import_list_item(item_id).await.unwrap();
    let media_id = item.media_item_id.unwrap();
    let members: Vec<collection_items::Model> = collection_items::Entity::find()
        .filter(collection_items::Column::MediaItemId.eq(DbUuid(media_id)))
        .all(env.state.db.conn())
        .await
        .unwrap();
    assert!(members.is_empty());
    assert!(
        collections::Entity::find_by_id(DbUuid(targets.collection))
            .one(env.state.db.conn())
            .await
            .unwrap()
            .is_some()
    );
}

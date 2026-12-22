//! `UpgradeSweep` and the upgrade modes of `MovieSearch` / `TVShowSearch`:
//! eligibility queueing, batch/lead/budget rules, season-pack routing,
//! language buckets, candidate filtering and grab metadata.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::format_push_string,
    clippy::items_after_statements,
    clippy::await_holding_lock,
    clippy::type_complexity,
    reason = "test: setup and assertion failures must fail the test"
)]

use crate::common;

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::SubsecRound as _;
use common::FakeServer;
use mydia_config::SettingsRegistry;
use mydia_core::clock::Clock as _;
use mydia_db::harness::{backends, execute_all};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_indexers::IndexersFeature;
use mydia_indexers::backoff::SearchBackoffs;
use mydia_indexers::configs::{ConfigStore, IndexerConfigInput};
use mydia_indexers::hooks::{DownloadGrab, FilePreviewError, GrabError, GrabTarget};
use mydia_indexers::jobs::{
    self, MOVIE_SEARCH, SearchLimits, TV_SHOW_SEARCH, UPGRADE_FINALIZE, UPGRADE_SWEEP,
};
use mydia_indexers::model::{ManualFilePreview, ManualGrabInput, ManualGrabOutcome, SearchResult};
use mydia_jobs::{Job, JobState, Jobs, WorkerDef};
use mydia_library::hooks::{EpisodeSeasonKey, UpgradeDownloadInfo, UpgradeDownloads};
use mydia_quality::{
    QualityDirectory, QualityProfileInput, QualityService, QualityStandards, UpgradeReason,
};
use sea_orm::{ConnectionTrait as _, EntityTrait as _};
use serde_json::{Value, json};
use uuid::Uuid;

const TS: &str = "2026-01-01T00:00:00Z";

fn standards() -> QualityStandards {
    QualityStandards {
        preferred_resolutions: Some(vec!["2160p".to_owned(), "1080p".to_owned()]),
        preferred_video_codecs: Some(vec!["h265".to_owned(), "h264".to_owned()]),
        preferred_audio_codecs: Some(vec!["eac3".to_owned(), "aac".to_owned()]),
        preferred_sources: Some(vec!["BluRay".to_owned(), "WEB-DL".to_owned()]),
        ..QualityStandards::default()
    }
}

fn season_standards() -> QualityStandards {
    QualityStandards {
        preferred_resolutions: Some(vec!["2160p".to_owned()]),
        preferred_audio_channels: Some(vec!["5.1".to_owned()]),
        ..QualityStandards::default()
    }
}

#[derive(Clone, Default)]
struct FakeDownloads {
    occupying_items: HashSet<Uuid>,
    occupying_episodes: HashSet<Uuid>,
    active_packs: HashSet<(Uuid, i32)>,
    downloads: std::collections::HashMap<Uuid, UpgradeDownloadInfo>,
}

#[async_trait]
impl UpgradeDownloads for FakeDownloads {
    async fn occupying_media_item_ids(&self) -> Result<HashSet<Uuid>, String> {
        Ok(self.occupying_items.clone())
    }

    async fn occupying_episode_ids(&self) -> Result<HashSet<Uuid>, String> {
        Ok(self.occupying_episodes.clone())
    }

    async fn episodes_in_active_season_packs(
        &self,
        episodes: &[EpisodeSeasonKey],
    ) -> Result<HashSet<Uuid>, String> {
        Ok(episodes
            .iter()
            .filter(|episode| {
                self.active_packs
                    .contains(&(episode.media_item_id, episode.season_number))
            })
            .map(|episode| episode.episode_id)
            .collect())
    }

    async fn upgrade_download(
        &self,
        download_id: Uuid,
    ) -> Result<Option<UpgradeDownloadInfo>, String> {
        Ok(self.downloads.get(&download_id).cloned())
    }

    async fn blacklist_upgrade_release(
        &self,
        _download_id: Uuid,
        _media_file_id: Option<Uuid>,
    ) -> Result<bool, String> {
        Ok(true)
    }

    async fn blacklist_redundant_upgrade(
        &self,
        _download_id: Uuid,
        _target_media_file_id: Uuid,
    ) -> Result<bool, String> {
        Ok(true)
    }
}

struct RecordingGrab {
    calls: Mutex<Vec<(String, GrabTarget)>>,
}

#[async_trait]
impl DownloadGrab for RecordingGrab {
    async fn initiate(&self, result: &SearchResult, target: &GrabTarget) -> Result<(), String> {
        self.calls
            .lock()
            .unwrap()
            .push((result.title.clone(), target.clone()));
        Ok(())
    }

    async fn initiate_manual(
        &self,
        _request: &ManualGrabInput,
    ) -> Result<ManualGrabOutcome, GrabError> {
        Err(GrabError::Internal("unused".to_owned()))
    }

    async fn file_choice_available(&self) -> bool {
        false
    }

    async fn preview_files(
        &self,
        _request: &ManualGrabInput,
    ) -> Result<ManualFilePreview, FilePreviewError> {
        Err(FilePreviewError::Unsupported)
    }
}

struct Env {
    _test_db: mydia_db::harness::TestDb,
    db: mydia_db::Db,
    clock: Arc<mydia_core::clock::FixedClock>,
    config: mydia_config::ConfigHandle,
    events: EventBus,
    quality: Arc<QualityService>,
    jobs: Arc<Jobs>,
    downloads: FakeDownloads,
}

async fn make_env(backend: mydia_db::Backend, env: &[(&str, &str)]) -> Env {
    let test_env = common::test_env(backend, env, "").await;
    let db = test_env.db.db().clone();
    let quality = Arc::new(QualityService::new(
        db.clone(),
        test_env.config.clone(),
        EventBus::new(64),
        test_env.clock.clone(),
    ));
    let jobs = Arc::new(Jobs::new(db.clone(), test_env.clock.clone()));
    Env {
        _test_db: test_env.db,
        db,
        clock: test_env.clock,
        config: test_env.config,
        events: EventBus::new(64),
        quality,
        jobs,
        downloads: FakeDownloads::default(),
    }
}

fn build_state(env: &Env, configure: impl FnOnce(&mut ServicesBuilder)) -> AppState {
    let mut services = ServicesBuilder::default();
    let ctx = ProvideCtx {
        db: env.db.clone(),
        events: env.events.clone(),
        clock: env.clock.clone(),
        config: env.config.clone(),
    };
    IndexersFeature.provide(&ctx, &mut services).unwrap();
    services
        .insert::<dyn QualityDirectory>(env.quality.clone())
        .unwrap();
    services
        .insert::<dyn UpgradeDownloads>(Arc::new(env.downloads.clone()))
        .unwrap();
    services.insert(env.jobs.clone()).unwrap();
    services
        .insert(Arc::new(SearchLimits {
            delay: std::time::Duration::ZERO,
            ..SearchLimits::default()
        }))
        .unwrap();
    configure(&mut services);
    AppState {
        db: env.db.clone(),
        events: env.events.clone(),
        config: env.config.clone(),
        clock: env.clock.clone(),
        services: services.build(),
        settings: Arc::new(SettingsRegistry::default()),
    }
}

async fn make_profile(
    env: &Env,
    standards: QualityStandards,
    upgrades_allowed: bool,
    cutoff: i32,
    margin: i32,
) -> Uuid {
    env.quality
        .create_profile(QualityProfileInput {
            name: format!("Profile {}", Uuid::new_v4()),
            description: None,
            upgrades_allowed: Some(upgrades_allowed),
            upgrade_until_score: Some(cutoff),
            min_upgrade_margin: Some(margin),
            grab_delay_hours: Some(0),
            quality_standards: standards,
        })
        .await
        .unwrap()
        .id
}

async fn exec(db: &mydia_db::Db, sql: &str) {
    execute_all(db, &[sql]).await;
}

fn text_opt(value: Option<&str>) -> String {
    value.map_or("NULL".to_owned(), |v| {
        format!("'{}'", v.replace('\'', "''"))
    })
}

fn uuid_opt(value: Option<Uuid>) -> String {
    value.map_or("NULL".to_owned(), |id| format!("'{id}'"))
}

async fn insert_item(
    db: &mydia_db::Db,
    id: Uuid,
    kind: &str,
    title: &str,
    profile: Uuid,
    metadata: Option<Value>,
    download_audio_language: Option<&str>,
) {
    let metadata = metadata.map(|v| v.to_string());
    exec(
        db,
        &format!(
            "INSERT INTO media_items (id, type, title, monitored, quality_profile_id, metadata, \
             download_audio_language, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', {}, TRUE, '{profile}', {}, {}, '{TS}', '{TS}')",
            text_opt(Some(title)),
            text_opt(metadata.as_deref()),
            text_opt(download_audio_language),
        ),
    )
    .await;
}

async fn insert_episode(
    db: &mydia_db::Db,
    id: Uuid,
    show: Uuid,
    season: i32,
    ep: i32,
    monitored: bool,
) {
    exec(
        db,
        &format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, monitored, \
             inserted_at, updated_at) VALUES ('{id}', '{show}', {season}, {ep}, {}, '{TS}', '{TS}')",
            if monitored { "TRUE" } else { "FALSE" }
        ),
    )
    .await;
}

#[allow(
    clippy::too_many_arguments,
    reason = "mirrors the Elixir fixture attributes"
)]
async fn insert_file(
    db: &mydia_db::Db,
    id: Uuid,
    show_or_movie: Option<Uuid>,
    episode: Option<Uuid>,
    resolution: &str,
    codec: &str,
    audio_codec: &str,
    metadata: Value,
    analyzed: bool,
    size: i64,
) {
    let metadata = metadata.to_string();
    let analyzed_at = if analyzed {
        format!("'{TS}'")
    } else {
        "NULL".to_owned()
    };
    exec(
        db,
        &format!(
            "INSERT INTO media_files (id, media_item_id, episode_id, relative_path, size, resolution, \
             codec, audio_codec, metadata, analyzed_at, inserted_at, updated_at) \
             VALUES ('{id}', {}, {}, 'f/{id}.mkv', {size}, '{resolution}', '{codec}', '{audio_codec}', {}, {analyzed_at}, '{TS}', '{TS}')",
            uuid_opt(show_or_movie),
            uuid_opt(episode),
            text_opt(Some(&metadata)),
        ),
    )
    .await;
}

async fn link_episode(db: &mydia_db::Db, file: Uuid, episode: Uuid) {
    exec(
        db,
        &format!(
            "INSERT INTO media_file_episodes (id, media_file_id, episode_id, inserted_at, updated_at) \
             VALUES ('{}', '{file}', '{episode}', '{TS}', '{TS}')",
            Uuid::new_v4()
        ),
    )
    .await;
}

fn quality_meta(audio: &str) -> Value {
    json!({"audio_codec_raw": audio})
}

fn language_meta(languages: &[&str]) -> Value {
    json!({
        "streams": languages
            .iter()
            .enumerate()
            .map(|(i, language)| json!({"index": i + 1, "type": "audio", "language": language}))
            .collect::<Vec<_>>()
    })
}

async fn movie_with_file(env: &Env, profile: Uuid, resolution: &str, audio: &str) -> (Uuid, Uuid) {
    let movie = Uuid::new_v4();
    insert_item(
        &env.db,
        movie,
        "movie",
        &format!("Movie {movie}"),
        profile,
        Some(json!({"original_language":"ja"})),
        None,
    )
    .await;
    let file = Uuid::new_v4();
    insert_file(
        &env.db,
        file,
        Some(movie),
        None,
        resolution,
        "h264",
        "aac",
        quality_meta(audio),
        true,
        2 * 1024 * 1024 * 1024,
    )
    .await;
    (movie, file)
}

fn job(worker: &str, args: Value) -> Job {
    let now = chrono::Utc::now();
    Job {
        id: 1,
        state: JobState::Executing,
        queue: "default".to_owned(),
        worker: worker.to_owned(),
        args,
        meta: json!({}),
        tags: Vec::new(),
        errors: Vec::new(),
        attempt: 1,
        max_attempts: 3,
        priority: 0,
        inserted_at: now,
        scheduled_at: now,
        attempted_at: None,
        attempted_by: Vec::new(),
        cancelled_at: None,
        completed_at: None,
        discarded_at: None,
    }
}

async fn job_rows(db: &mydia_db::Db) -> Vec<(String, Value)> {
    let rows = db
        .conn()
        .query_all_raw(sea_orm::Statement::from_string(
            db.conn().get_database_backend(),
            "SELECT worker, CAST(args AS TEXT) AS args FROM oban_jobs ORDER BY id",
        ))
        .await
        .unwrap();
    rows.into_iter()
        .map(|row| {
            let worker: String = sea_orm::TryGetable::try_get_by_index(&row, 0).unwrap();
            let args: String = sea_orm::TryGetable::try_get_by_index(&row, 1).unwrap();
            (worker, serde_json::from_str(&args).unwrap())
        })
        .collect()
}

fn worker(state: &AppState, def: &WorkerDef) -> Arc<dyn mydia_jobs::Worker> {
    jobs::workers(state)
        .into_iter()
        .find(|worker| worker.def().name == def.name)
        .unwrap()
}

async fn last_check(db: &mydia_db::Db, id: Uuid) -> Option<UtcSeconds> {
    use mydia_library::entities::media_items;
    media_items::Entity::find_by_id(DbUuid(id))
        .one(db.conn())
        .await
        .unwrap()
        .unwrap()
        .last_upgrade_check_at
}

async fn episode_last_check(db: &mydia_db::Db, id: Uuid) -> Option<UtcSeconds> {
    use mydia_library::entities::episodes;
    episodes::Entity::find_by_id(DbUuid(id))
        .one(db.conn())
        .await
        .unwrap()
        .unwrap()
        .last_upgrade_check_at
}

fn xml(items: &[(&str, &str, u64)]) -> String {
    let mut out = String::from(
        r#"<?xml version="1.0"?><rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>"#,
    );
    for (title, guid, size) in items {
        out.push_str(&format!(
            r#"<item><title>{title}</title><guid>{guid}</guid><enclosure url="http://example.test/dl/{guid}.torrent" length="{size}"/><torznab:attr name="category" value="2040"/><torznab:attr name="seeders" value="20"/><torznab:attr name="peers" value="2"/></item>"#
        ));
    }
    out.push_str("</channel></rss>");
    out
}

async fn add_indexer(env: &Env, base: &str) {
    ConfigStore::new(env.db.clone(), env.config.clone())
        .create_indexer(IndexerConfigInput {
            name: Some("Test".to_owned()),
            kind: Some("jackett".to_owned()),
            base_url: Some(base.to_owned()),
            api_key: Some("key".to_owned()),
            ..IndexerConfigInput::default()
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn sweep_disabled_batch_size_and_lead_alternation() {
    for backend in backends() {
        let env = make_env(backend, &[("UPGRADE_SWEEP_ENABLED", "false")]).await;
        let profile = make_profile(&env, standards(), true, 100, 5).await;
        let (movie, _) = movie_with_file(&env, profile, "720p", "AAC Stereo").await;
        let state = build_state(&env, |_| {});
        assert_eq!(
            worker(&state, &UPGRADE_SWEEP)
                .perform(&job(UPGRADE_SWEEP.name, json!({})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        assert!(job_rows(&env.db).await.is_empty());
        assert!(last_check(&env.db, movie).await.is_none());

        let env = make_env(
            backend,
            &[
                ("UPGRADE_SWEEP_ENABLED", "true"),
                ("UPGRADE_SWEEP_BATCH_SIZE", "3"),
            ],
        )
        .await;
        let profile = make_profile(&env, standards(), true, 100, 5).await;
        let mut movies = Vec::new();
        for _ in 0..5 {
            movies.push(movie_with_file(&env, profile, "720p", "AAC Stereo").await);
        }
        let state = build_state(&env, |_| {});
        assert_eq!(
            worker(&state, &UPGRADE_SWEEP)
                .perform(&job(UPGRADE_SWEEP.name, json!({"lead": "movies"})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let jobs = job_rows(&env.db).await;
        assert_eq!(jobs.len(), 3);
        assert!(
            jobs.iter()
                .all(|(worker, args)| { worker == MOVIE_SEARCH.name && args["mode"] == "upgrade" })
        );
        let mut stamped_count = 0;
        for (movie, _) in &movies {
            if last_check(&env.db, *movie).await.is_some() {
                stamped_count += 1;
            }
        }
        assert_eq!(stamped_count, 3);
        assert_eq!(jobs[0].1["reasons"], json!(["quality"]));

        // Fixed clock 2026-01-01 has even Gregorian days: no lead arg
        // derives movies first; with budget 1 the episode season gets nothing.
        let env = make_env(
            backend,
            &[
                ("UPGRADE_SWEEP_ENABLED", "true"),
                ("UPGRADE_SWEEP_BATCH_SIZE", "1"),
            ],
        )
        .await;
        let profile = make_profile(&env, standards(), true, 100, 5).await;
        let _ = movie_with_file(&env, profile, "720p", "AAC Stereo").await;
        let show_profile = make_profile(&env, season_standards(), true, 90, 5).await;
        let show = Uuid::new_v4();
        insert_item(
            &env.db,
            show,
            "tv_show",
            "Show",
            show_profile,
            Some(json!({"original_language":"ja"})),
            None,
        )
        .await;
        for ep in 1..=10 {
            let episode = Uuid::new_v4();
            insert_episode(&env.db, episode, show, 1, ep, true).await;
            if ep <= 8 {
                let file = Uuid::new_v4();
                insert_file(
                    &env.db,
                    file,
                    None,
                    Some(episode),
                    "720p",
                    "h264",
                    "aac",
                    quality_meta("AAC Stereo"),
                    true,
                    100,
                )
                .await;
                link_episode(&env.db, file, episode).await;
            }
        }
        let state = build_state(&env, |_| {});
        assert_eq!(
            worker(&state, &UPGRADE_SWEEP)
                .perform(&job(UPGRADE_SWEEP.name, json!({})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let jobs = job_rows(&env.db).await;
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].0, MOVIE_SEARCH.name);
    }
}

#[tokio::test]
async fn sweep_episode_pack_routing_target_and_backoff() {
    for backend in backends() {
        let env = make_env(
            backend,
            &[
                ("UPGRADE_SWEEP_ENABLED", "true"),
                ("UPGRADE_SWEEP_BATCH_SIZE", "50"),
            ],
        )
        .await;
        let profile = make_profile(&env, season_standards(), true, 90, 5).await;
        let show = Uuid::new_v4();
        insert_item(
            &env.db,
            show,
            "tv_show",
            "Kaiju Garden",
            profile,
            Some(json!({"original_language":"ja"})),
            None,
        )
        .await;
        let mut files = Vec::new();
        for ep in 1..=10 {
            let episode = Uuid::new_v4();
            insert_episode(&env.db, episode, show, 1, ep, true).await;
            if ep <= 8 {
                let audio = if ep == 4 { "AAC 5.1" } else { "AAC Stereo" };
                let file = Uuid::new_v4();
                insert_file(
                    &env.db,
                    file,
                    None,
                    Some(episode),
                    "720p",
                    "h264",
                    "aac",
                    quality_meta(audio),
                    true,
                    100,
                )
                .await;
                link_episode(&env.db, file, episode).await;
                files.push((episode, file, ep));
            }
        }
        let best_file = files.iter().find(|(_, _, ep)| *ep == 4).unwrap().1;
        let state = build_state(&env, |_| {});
        assert_eq!(
            worker(&state, &UPGRADE_SWEEP)
                .perform(&job(UPGRADE_SWEEP.name, json!({"lead": "episodes"})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let jobs = job_rows(&env.db).await;
        assert_eq!(jobs.len(), 1, "{backend:?}");
        assert_eq!(jobs[0].0, TV_SHOW_SEARCH.name);
        assert_eq!(jobs[0].1["mode"], "upgrade_season");
        assert_eq!(jobs[0].1["media_item_id"], show.to_string());
        assert_eq!(jobs[0].1["season_number"], 1);
        assert_eq!(jobs[0].1["media_file_id"], best_file.to_string());
        for (episode, _, _) in &files {
            assert!(episode_last_check(&env.db, *episode).await.is_some());
        }

        // A season in season_upgrade backoff falls through to individual
        // episode searches instead (each episode_upgrade bucket is open).
        let backoffs = SearchBackoffs::new(env.db.clone());
        backoffs
            .record_failure(
                "season_upgrade",
                show,
                "all_filtered",
                Some(1),
                env.clock.now(),
            )
            .await
            .unwrap();
        let env2 = make_env(
            backend,
            &[
                ("UPGRADE_SWEEP_ENABLED", "true"),
                ("UPGRADE_SWEEP_BATCH_SIZE", "50"),
            ],
        )
        .await;
        let profile2 = make_profile(&env2, season_standards(), true, 90, 5).await;
        let show2 = Uuid::new_v4();
        insert_item(
            &env2.db,
            show2,
            "tv_show",
            "Kaiju Garden",
            profile2,
            Some(json!({"original_language":"ja"})),
            None,
        )
        .await;
        let mut ep_files = Vec::new();
        for ep in 1..=10 {
            let episode = Uuid::new_v4();
            insert_episode(&env2.db, episode, show2, 1, ep, true).await;
            if ep <= 8 {
                let file = Uuid::new_v4();
                insert_file(
                    &env2.db,
                    file,
                    None,
                    Some(episode),
                    "720p",
                    "h264",
                    "aac",
                    quality_meta("AAC Stereo"),
                    true,
                    100,
                )
                .await;
                link_episode(&env2.db, file, episode).await;
                ep_files.push((episode, file));
            }
        }
        SearchBackoffs::new(env2.db.clone())
            .record_failure(
                "season_upgrade",
                show2,
                "all_filtered",
                Some(1),
                env2.clock.now(),
            )
            .await
            .unwrap();
        let state2 = build_state(&env2, |_| {});
        assert_eq!(
            worker(&state2, &UPGRADE_SWEEP)
                .perform(&job(UPGRADE_SWEEP.name, json!({"lead": "episodes"})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let jobs2 = job_rows(&env2.db).await;
        assert_eq!(jobs2.len(), 8, "{backend:?}");
        for (episode, file) in &ep_files {
            assert!(jobs2.iter().any(|(worker, args)| {
                worker == TV_SHOW_SEARCH.name
                    && args["mode"] == "upgrade_episode"
                    && args["episode_id"] == episode.to_string()
                    && args["media_file_id"] == file.to_string()
            }));
        }
        let _ = files;
        let _ = best_file;
    }
}

#[tokio::test]
async fn sweep_episode_budget_skips_oversized_group_unstamped() {
    for backend in backends() {
        let env = make_env(
            backend,
            &[
                ("UPGRADE_SWEEP_ENABLED", "true"),
                ("UPGRADE_SWEEP_BATCH_SIZE", "10"),
            ],
        )
        .await;
        let profile = make_profile(&env, season_standards(), true, 90, 5).await;
        let oversized_show = Uuid::parse_str("00000000-0000-4000-8000-000000000001").unwrap();
        let affordable_show = Uuid::parse_str("00000000-0000-4000-8000-000000000002").unwrap();
        for (show, below) in [(oversized_show, 13), (affordable_show, 2)] {
            insert_item(
                &env.db,
                show,
                "tv_show",
                "Show",
                profile,
                Some(json!({"original_language":"ja"})),
                None,
            )
            .await;
            for ep in 1..=20 {
                let episode = Uuid::new_v4();
                insert_episode(&env.db, episode, show, 1, ep, true).await;
                if ep <= below {
                    let file = Uuid::new_v4();
                    insert_file(
                        &env.db,
                        file,
                        None,
                        Some(episode),
                        "720p",
                        "h264",
                        "aac",
                        quality_meta("AAC Stereo"),
                        true,
                        100,
                    )
                    .await;
                    link_episode(&env.db, file, episode).await;
                }
            }
        }
        let big_episodes: Vec<Uuid> = {
            use mydia_library::entities::episodes;
            use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
            episodes::Entity::find()
                .filter(episodes::Column::MediaItemId.eq(DbUuid(oversized_show)))
                .all(env.db.conn())
                .await
                .unwrap()
                .into_iter()
                .take(13)
                .map(|e| e.id.0)
                .collect()
        };
        let small_episodes: Vec<Uuid> = {
            use mydia_library::entities::episodes;
            use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
            episodes::Entity::find()
                .filter(episodes::Column::MediaItemId.eq(DbUuid(affordable_show)))
                .all(env.db.conn())
                .await
                .unwrap()
                .into_iter()
                .take(2)
                .map(|e| e.id.0)
                .collect()
        };
        let state = build_state(&env, |_| {});
        assert_eq!(
            worker(&state, &UPGRADE_SWEEP)
                .perform(&job(UPGRADE_SWEEP.name, json!({"lead": "episodes"})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let jobs = job_rows(&env.db).await;
        assert_eq!(jobs.len(), 2, "{backend:?}");
        assert!(jobs.iter().all(|(worker, args)| {
            worker == TV_SHOW_SEARCH.name && args["mode"] == "upgrade_episode"
        }));
        for episode in &small_episodes {
            assert!(episode_last_check(&env.db, *episode).await.is_some());
        }
        for episode in &big_episodes {
            assert!(episode_last_check(&env.db, *episode).await.is_none());
        }
    }
}

#[tokio::test]
async fn sweep_movie_and_language_reasons_and_scope() {
    for backend in backends() {
        let env = make_env(
            backend,
            &[
                ("UPGRADE_SWEEP_ENABLED", "true"),
                ("UPGRADE_SWEEP_BATCH_SIZE", "50"),
            ],
        )
        .await;
        let quality_allowed = make_profile(&env, standards(), true, 100, 5).await;
        let language_only = make_profile(&env, standards(), false, 100, 5).await;

        // Movie below cutoff and missing language: one search with both reasons.
        let both_movie = Uuid::new_v4();
        insert_item(
            &env.db,
            both_movie,
            "movie",
            "Both",
            quality_allowed,
            Some(json!({"original_language":"ja"})),
            None,
        )
        .await;
        let both_file = Uuid::new_v4();
        insert_file(
            &env.db,
            both_file,
            Some(both_movie),
            None,
            "720p",
            "h264",
            "aac",
            json!({"audio_codec_raw":"AAC Stereo","streams":[{"type":"audio","language":"ita"}]}),
            true,
            100,
        )
        .await;

        // Language-only gap even though upgrades_allowed is false.
        let italian_movie = Uuid::new_v4();
        insert_item(
            &env.db,
            italian_movie,
            "movie",
            "Italian",
            language_only,
            Some(json!({"original_language":"ja"})),
            None,
        )
        .await;
        let italian_file = Uuid::new_v4();
        insert_file(
            &env.db,
            italian_file,
            Some(italian_movie),
            None,
            "1080p",
            "h264",
            "aac",
            language_meta(&["ita"]),
            true,
            100,
        )
        .await;

        // Clean language file; never checked and stamped clean.
        let clean_movie = Uuid::new_v4();
        insert_item(
            &env.db,
            clean_movie,
            "movie",
            "Clean",
            language_only,
            Some(json!({"original_language":"ja"})),
            None,
        )
        .await;
        let clean_file = Uuid::new_v4();
        insert_file(
            &env.db,
            clean_file,
            Some(clean_movie),
            None,
            "1080p",
            "h264",
            "aac",
            language_meta(&["jpn"]),
            true,
            100,
        )
        .await;

        let state = build_state(&env, |_| {});
        assert_eq!(
            worker(&state, &UPGRADE_SWEEP)
                .perform(&job(UPGRADE_SWEEP.name, json!({"lead": "movies"})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let jobs = job_rows(&env.db).await;
        let both_job = jobs
            .iter()
            .find(|(_, args)| args["media_item_id"] == both_movie.to_string())
            .unwrap();
        assert_eq!(both_job.1["mode"], "upgrade");
        assert_eq!(both_job.1["reasons"], json!(["quality", "language"]));
        assert_eq!(both_job.1["media_file_id"], both_file.to_string());
        let italian_job = jobs
            .iter()
            .find(|(_, args)| args["media_item_id"] == italian_movie.to_string())
            .unwrap();
        assert_eq!(italian_job.1["reasons"], json!(["language"]));
        assert_eq!(italian_job.1["media_file_id"], italian_file.to_string());
        assert!(
            !jobs
                .iter()
                .any(|(_, args)| args["media_item_id"] == clean_movie.to_string())
        );
        use mydia_library::entities::media_items;
        let clean_row = media_items::Entity::find_by_id(DbUuid(clean_movie))
            .one(env.db.conn())
            .await
            .unwrap()
            .unwrap();
        assert!(clean_row.last_language_check_at.is_some());
        assert!(clean_row.last_upgrade_check_at.is_none());

        // A scoped sweep runs language only, even for a below-cutoff movie.
        let env_scope = make_env(
            backend,
            &[
                ("UPGRADE_SWEEP_ENABLED", "true"),
                ("UPGRADE_SWEEP_BATCH_SIZE", "50"),
            ],
        )
        .await;
        let profile = make_profile(&env_scope, standards(), true, 100, 5).await;
        let scoped = Uuid::new_v4();
        insert_item(
            &env_scope.db,
            scoped,
            "movie",
            "Scoped",
            profile,
            Some(json!({"original_language":"ja"})),
            None,
        )
        .await;
        let scoped_file = Uuid::new_v4();
        insert_file(
            &env_scope.db,
            scoped_file,
            Some(scoped),
            None,
            "720p",
            "h264",
            "aac",
            json!({"audio_codec_raw":"AAC Stereo","streams":[{"type":"audio","language":"ita"}]}),
            true,
            100,
        )
        .await;
        let other = movie_with_file(&env_scope, profile, "720p", "AAC Stereo").await;
        let state_scope = build_state(&env_scope, |_| {});
        assert_eq!(
            worker(&state_scope, &UPGRADE_SWEEP)
                .perform(&job(
                    UPGRADE_SWEEP.name,
                    json!({"media_item_id": scoped.to_string()})
                ))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let jobs = job_rows(&env_scope.db).await;
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].1["media_item_id"], scoped.to_string());
        assert_eq!(jobs[0].1["reasons"], json!(["language"]));
        let _ = other;

        // Language give-up after 90 days excludes the item entirely.
        let env_giveup = make_env(backend, &[("UPGRADE_SWEEP_ENABLED", "true")]).await;
        let profile = make_profile(&env_giveup, standards(), false, 100, 5).await;
        let stale = Uuid::new_v4();
        insert_item(
            &env_giveup.db,
            stale,
            "movie",
            "Stale",
            profile,
            Some(json!({"original_language":"ja"})),
            None,
        )
        .await;
        let stale_file = Uuid::new_v4();
        insert_file(
            &env_giveup.db,
            stale_file,
            Some(stale),
            None,
            "1080p",
            "h264",
            "aac",
            language_meta(&["ita"]),
            true,
            100,
        )
        .await;
        let old = env_giveup.clock.now().trunc_subsecs(0) - chrono::Duration::days(91);
        execute_all(
            &env_giveup.db,
            &[&format!(
                "INSERT INTO search_backoffs (id, resource_type, resource_id, failure_count, \
                 first_failed_at, next_eligible_at, inserted_at, updated_at) \
                 VALUES ('{}', 'movie_language_upgrade', '{stale}', 1, '{}', '{TS}', '{TS}', '{TS}')",
                Uuid::new_v4(),
                old.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            )],
        )
        .await;
        let state_giveup = build_state(&env_giveup, |_| {});
        assert_eq!(
            worker(&state_giveup, &UPGRADE_SWEEP)
                .perform(&job(UPGRADE_SWEEP.name, json!({})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        assert!(job_rows(&env_giveup.db).await.is_empty());
    }
}

#[tokio::test]
async fn movie_search_upgrade_filters_and_grabs_with_target_metadata() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            let body = xml(&[
                ("Movie.Title.2026.720p.BluRay.x264-GRP", "low", 2_000_000),
                (
                    "Movie.Title.2026.1080p.BluRay.DDP5.1.x265-GRP",
                    "high",
                    8_000_000,
                ),
            ]);
            common::xml_response(200, body)
        }))
        .await;
        let env = make_env(backend, &[]).await;
        add_indexer(&env, &server.base).await;
        let profile = make_profile(&env, standards(), true, 100, 5).await;
        let movie = Uuid::new_v4();
        insert_item(
            &env.db,
            movie,
            "movie",
            "Movie Title",
            profile,
            Some(json!({"original_language":"en"})),
            None,
        )
        .await;
        let file = Uuid::new_v4();
        insert_file(
            &env.db,
            file,
            Some(movie),
            None,
            "720p",
            "h264",
            "aac",
            quality_meta("AAC Stereo"),
            true,
            2 * 1024 * 1024 * 1024,
        )
        .await;
        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let state = build_state(&env, |services| {
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let outcome = worker(&state, &MOVIE_SEARCH)
            .perform(&job(
                MOVIE_SEARCH.name,
                json!({
                    "mode": "upgrade",
                    "media_item_id": movie.to_string(),
                    "media_file_id": file.to_string(),
                    "reasons": ["quality"]
                }),
            ))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok, "{backend:?}");
        let calls = grab.calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "{backend:?}");
        assert_eq!(calls[0].0, "Movie.Title.2026.1080p.BluRay.DDP5.1.x265-GRP");
        let target = &calls[0].1;
        assert_eq!(target.media_item_id, Some(movie));
        assert!(target.manual);
        let upgrade = target.upgrade_target.as_ref().unwrap();
        assert_eq!(upgrade.media_file_id, file);
        assert_eq!(upgrade.reason, "quality");
        drop(calls);

        // All results filtered: both reason buckets record a failure and no
        // grab happens; a stale "movie" bucket is untouched.
        let server_low = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                xml(&[("Movie.Title.2026.720p.BluRay.x264-GRP", "low", 2_000_000)]),
            )
        }))
        .await;
        let env_low = make_env(backend, &[]).await;
        add_indexer(&env_low, &server_low.base).await;
        let profile = make_profile(&env_low, standards(), true, 100, 5).await;
        let movie = Uuid::new_v4();
        insert_item(
            &env_low.db,
            movie,
            "movie",
            "Movie Title",
            profile,
            Some(json!({"original_language":"en"})),
            None,
        )
        .await;
        let file = Uuid::new_v4();
        insert_file(
            &env_low.db,
            file,
            Some(movie),
            None,
            "4K",
            "h264",
            "ac3",
            quality_meta("AC3 5.1"),
            true,
            2 * 1024 * 1024 * 1024,
        )
        .await;
        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let state = build_state(&env_low, |services| {
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let outcome = worker(&state, &MOVIE_SEARCH)
            .perform(&job(
                MOVIE_SEARCH.name,
                json!({
                    "mode": "upgrade",
                    "media_item_id": movie.to_string(),
                    "media_file_id": file.to_string(),
                    "reasons": ["quality", "language"]
                }),
            ))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok, "{backend:?}");
        assert!(grab.calls.lock().unwrap().is_empty());
        let backoffs = SearchBackoffs::new(env_low.db.clone());
        for bucket in ["movie_upgrade", "movie_language_upgrade"] {
            let row = backoffs
                .get(bucket, movie, None)
                .await
                .unwrap()
                .unwrap_or_else(|| panic!("missing {bucket} backoff"));
            assert_eq!(row.failure_count, 1);
            assert_eq!(row.last_failure_reason.as_deref(), Some("all_filtered"));
        }
        assert!(backoffs.get("movie", movie, None).await.unwrap().is_none());

        // Language upgrade beats quality: show override en, old ja, candidate
        // 720p English Dub wins with reason language.
        let server_lang = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                xml(&[(
                    "Movie.Title.2026.720p.WEB-DL.English.Dub.x264-GRP",
                    "dub",
                    3_000_000,
                )]),
            )
        }))
        .await;
        let env_lang = make_env(backend, &[]).await;
        add_indexer(&env_lang, &server_lang.base).await;
        let profile = make_profile(&env_lang, standards(), true, 100, 5).await;
        let movie = Uuid::new_v4();
        insert_item(
            &env_lang.db,
            movie,
            "movie",
            "Movie Title",
            profile,
            Some(json!({"original_language":"ja"})),
            Some("en"),
        )
        .await;
        let file = Uuid::new_v4();
        insert_file(
            &env_lang.db,
            file,
            Some(movie),
            None,
            "4K",
            "h264",
            "ac3",
            language_meta(&["jpn"]),
            true,
            2 * 1024 * 1024 * 1024,
        )
        .await;
        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let state = build_state(&env_lang, |services| {
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let outcome = worker(&state, &MOVIE_SEARCH)
            .perform(&job(
                MOVIE_SEARCH.name,
                json!({
                    "mode": "upgrade",
                    "media_item_id": movie.to_string(),
                    "media_file_id": file.to_string(),
                    "reasons": ["quality", "language"]
                }),
            ))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok, "{backend:?}");
        let calls = grab.calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "{backend:?}");
        assert_eq!(
            calls[0].1.upgrade_target.as_ref().unwrap().reason,
            "language"
        );
    }
}

#[tokio::test]
async fn tv_search_upgrade_episode_and_season_modes() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|req| {
            if req.query_value("q").is_some_and(|q| q.contains("S01E01")) {
                common::xml_response(
                    200,
                    xml(&[("Kaiju.Garden.S01E01.1080p.WEB-DL.x265-GRP", "ep", 4_000_000)]),
                )
            } else {
                common::xml_response(
                    200,
                    xml(&[("Kaiju.Garden.S01.1080p.WEB-DL.x265-GRP", "pack", 18_000_000)]),
                )
            }
        }))
        .await;
        let env = make_env(backend, &[]).await;
        add_indexer(&env, &server.base).await;
        let profile = make_profile(&env, standards(), true, 100, 5).await;
        let show = Uuid::new_v4();
        insert_item(
            &env.db,
            show,
            "tv_show",
            "Kaiju Garden",
            profile,
            Some(json!({"original_language":"ja"})),
            None,
        )
        .await;
        let episode = Uuid::new_v4();
        insert_episode(&env.db, episode, show, 1, 1, true).await;
        let ep_file = Uuid::new_v4();
        insert_file(
            &env.db,
            ep_file,
            None,
            Some(episode),
            "720p",
            "h264",
            "aac",
            quality_meta("AAC Stereo"),
            true,
            2 * 1024 * 1024 * 1024,
        )
        .await;
        link_episode(&env.db, ep_file, episode).await;

        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let state = build_state(&env, |services| {
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let outcome = worker(&state, &TV_SHOW_SEARCH)
            .perform(&job(
                TV_SHOW_SEARCH.name,
                json!({
                    "mode": "upgrade_episode",
                    "episode_id": episode.to_string(),
                    "media_file_id": ep_file.to_string(),
                    "reasons": ["quality"]
                }),
            ))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok, "{backend:?}");
        {
            let calls = grab.calls.lock().unwrap();
            assert_eq!(calls.len(), 1, "{backend:?}");
            assert_eq!(calls[0].0, "Kaiju.Garden.S01E01.1080p.WEB-DL.x265-GRP");
            assert_eq!(calls[0].1.episode_id, Some(episode));
            assert_eq!(calls[0].1.media_item_id, Some(show));
            assert!(calls[0].1.manual);
            assert_eq!(
                calls[0].1.upgrade_target.as_ref().unwrap().reason,
                "quality"
            );
        }

        // upgrade_season: pack candidate filtered with a normalised per-episode
        // size, grab carries all season episodes, and no fallback queries run.
        let episode2 = Uuid::new_v4();
        insert_episode(&env.db, episode2, show, 1, 2, true).await;
        let ep_file2 = Uuid::new_v4();
        insert_file(
            &env.db,
            ep_file2,
            None,
            Some(episode2),
            "720p",
            "h264",
            "aac",
            quality_meta("AAC Stereo"),
            true,
            2 * 1024 * 1024 * 1024,
        )
        .await;
        link_episode(&env.db, ep_file2, episode2).await;
        let grab2 = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let state2 = build_state(&env, |services| {
            let hook: Arc<dyn DownloadGrab> = grab2.clone();
            services.insert(hook).unwrap();
        });
        let before = server.requests.lock().unwrap().len();
        let outcome = worker(&state2, &TV_SHOW_SEARCH)
            .perform(&job(
                TV_SHOW_SEARCH.name,
                json!({
                    "mode": "upgrade_season",
                    "media_item_id": show.to_string(),
                    "season_number": 1,
                    "media_file_id": ep_file.to_string(),
                    "reasons": ["quality"]
                }),
            ))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok, "{backend:?}");
        let requests = server.requests.lock().unwrap();
        assert_eq!(
            requests.len(),
            before + 1,
            "season upgrade must not fall back"
        );
        let queries: Vec<String> = requests[before..]
            .iter()
            .filter_map(|req| req.query_value("q").map(str::to_owned))
            .collect();
        assert_eq!(queries, vec!["Kaiju Garden S01"]);
        let calls = grab2.calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "{backend:?}");
        assert_eq!(calls[0].1.season_number, Some(1));
        assert_eq!(calls[0].1.episode_id, None);
        let mut episode_ids = calls[0].1.episode_ids.clone();
        episode_ids.sort_unstable();
        let mut expected = vec![episode, episode2];
        expected.sort_unstable();
        assert_eq!(episode_ids, expected);
        assert_eq!(
            calls[0].1.upgrade_target.as_ref().unwrap().reason,
            "quality"
        );
        drop(calls);

        // Season upgrade no results: records season_upgrade backoff and does
        // not fall back to individual episode searches.
        let empty =
            FakeServer::start(FakeServer::handler(|_| common::xml_response(200, xml(&[])))).await;
        let env_empty = make_env(backend, &[]).await;
        add_indexer(&env_empty, &empty.base).await;
        let profile = make_profile(&env_empty, standards(), true, 100, 5).await;
        let show = Uuid::new_v4();
        insert_item(
            &env_empty.db,
            show,
            "tv_show",
            "Kaiju Garden",
            profile,
            Some(json!({"original_language":"ja"})),
            None,
        )
        .await;
        let ep = Uuid::new_v4();
        insert_episode(&env_empty.db, ep, show, 1, 1, true).await;
        let file = Uuid::new_v4();
        insert_file(
            &env_empty.db,
            file,
            None,
            Some(ep),
            "720p",
            "h264",
            "aac",
            quality_meta("AAC Stereo"),
            true,
            100,
        )
        .await;
        link_episode(&env_empty.db, file, ep).await;
        let state_empty = build_state(&env_empty, |_| {});
        let outcome = worker(&state_empty, &TV_SHOW_SEARCH)
            .perform(&job(
                TV_SHOW_SEARCH.name,
                json!({
                    "mode": "upgrade_season",
                    "media_item_id": show.to_string(),
                    "season_number": 1,
                    "media_file_id": file.to_string(),
                    "reasons": ["quality"]
                }),
            ))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok, "{backend:?}");
        assert_eq!(empty.requests.lock().unwrap().len(), 1);
        let backoffs = SearchBackoffs::new(env_empty.db.clone());
        let row = backoffs
            .get("season_upgrade", show, Some(1))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.failure_count, 1);
        assert_eq!(row.last_failure_reason.as_deref(), Some("no_results"));
    }
}

#[tokio::test]
async fn finalize_worker_device_and_provider_hook() {
    for backend in backends() {
        let env = make_env(backend, &[]).await;
        let state = build_state(&env, |_| {});
        let outcome = worker(&state, &UPGRADE_FINALIZE)
            .perform(&job(
                UPGRADE_FINALIZE.name,
                json!({"media_file_id": Uuid::new_v4().to_string()}),
            ))
            .await;
        match outcome {
            mydia_jobs::Outcome::Error(message) => assert!(message.contains("UpgradeFinalize")),
            other => panic!("expected missing hook error, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn upgrade_sweep_reregisters_backoffs_and_job_factory_hooks() {
    let env = make_env(mydia_db::Backend::Sqlite, &[]).await;
    let mut services = ServicesBuilder::default();
    let ctx = ProvideCtx {
        db: env.db.clone(),
        events: env.events.clone(),
        clock: env.clock.clone(),
        config: env.config.clone(),
    };
    IndexersFeature.provide(&ctx, &mut services).unwrap();
    let state = AppState {
        db: env.db.clone(),
        events: env.events.clone(),
        config: env.config.clone(),
        clock: env.clock.clone(),
        services: services.build(),
        settings: Arc::new(SettingsRegistry::default()),
    };
    assert!(
        state
            .services
            .get::<dyn mydia_library::hooks::UpgradeBackoffs>()
            .is_some()
    );
    let factory = state
        .services
        .get::<dyn mydia_library::hooks::UpgradeJobFactory>()
        .unwrap();
    let _job = factory.finalize_job(json!({"media_file_id": Uuid::new_v4()}));
}

#[tokio::test]
async fn upgrade_sweep_enqueues_finalize_through_job_factory() {
    let env = make_env(mydia_db::Backend::Sqlite, &[]).await;
    let state = build_state(&env, |_| {});
    let factory = state
        .services
        .get::<dyn mydia_library::hooks::UpgradeJobFactory>()
        .unwrap();
    let file_id = Uuid::new_v4();
    env.jobs
        .insert(factory.finalize_job(json!({"media_file_id": file_id})))
        .await
        .unwrap();
    let jobs = job_rows(&env.db).await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].0, "Mydia.Jobs.UpgradeFinalize");
    assert_eq!(jobs[0].1["media_file_id"], file_id.to_string());
    let _ = UpgradeReason::Quality;
}

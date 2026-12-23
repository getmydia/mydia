//! `Mydia.Upgrades`: eligibility, language policy, candidate merge, stamping,
//! current-best-file resolution, audio-preference invalidation and the
//! `finalize_upgrade` decision matrix on both database backends.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::manual_let_else,
    clippy::doc_markdown,
    clippy::manual_assert_eq,
    reason = "test: setup and assertion failures must fail loudly"
)]

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, SubsecRound as _, TimeZone as _, Utc};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_jobs::{Jobs, NewJob};
use mydia_library::Library;
use mydia_library::hooks::{
    EpisodeSeasonKey, MediaServerNotifier, UpgradeBackoff, UpgradeBackoffs, UpgradeDownloadInfo,
    UpgradeDownloads, UpgradeJobFactory,
};
use mydia_library::upgrades::{
    FinalizeOutcome, ReasonKind, UpgradeCandidate, upgrade_policy_with_server,
};
use mydia_quality::{QualityProfileInput, QualityService, QualityStandards, UpgradeReason};
use sea_orm::EntityTrait as _;
use serde_json::{Value, json};
use uuid::Uuid;

const TS: &str = "2026-01-01T00:00:00Z";

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 3, 1, 12, 0, 0).unwrap()
}

async fn config_for(db: &Db) -> ConfigHandle {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let loaded = load(&opts, db).await.unwrap();
    ConfigHandle::new(loaded, opts)
}

fn standards() -> QualityStandards {
    QualityStandards {
        preferred_resolutions: Some(vec!["2160p".to_owned(), "1080p".to_owned()]),
        preferred_video_codecs: Some(vec!["h265".to_owned(), "h264".to_owned()]),
        preferred_audio_codecs: Some(vec!["eac3".to_owned(), "aac".to_owned()]),
        preferred_sources: Some(vec!["BluRay".to_owned(), "WEB-DL".to_owned()]),
        ..QualityStandards::default()
    }
}

async fn make_profile(
    quality: &QualityService,
    name: &str,
    upgrades_allowed: bool,
    cutoff: Option<i32>,
    margin: Option<i32>,
) -> Uuid {
    quality
        .create_profile(QualityProfileInput {
            name: name.to_owned(),
            description: None,
            upgrades_allowed: Some(upgrades_allowed),
            upgrade_until_score: cutoff,
            min_upgrade_margin: margin,
            grab_delay_hours: Some(0),
            quality_standards: standards(),
        })
        .await
        .unwrap()
        .id
}

#[derive(Debug, Clone, Default)]
struct BackoffRow {
    resource_type: String,
    resource_id: Uuid,
    season_number: Option<i32>,
    next_eligible_at: Option<DateTime<Utc>>,
    first_failed_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Default)]
struct BackoffFixture(Arc<Mutex<Vec<BackoffRow>>>);

impl BackoffFixture {
    fn record(&self, resource_type: &str, resource_id: Uuid, season: Option<i32>) {
        let mut rows = self.0.lock().unwrap();
        if let Some(row) = rows.iter_mut().find(|row| {
            row.resource_type == resource_type
                && row.resource_id == resource_id
                && row.season_number == season
        }) {
            row.next_eligible_at = Some(now() + chrono::Duration::hours(1));
        } else {
            rows.push(BackoffRow {
                resource_type: resource_type.to_owned(),
                resource_id,
                season_number: season,
                next_eligible_at: Some(now() + chrono::Duration::hours(1)),
                first_failed_at: Some(now()),
            });
        }
    }

    fn insert(
        &self,
        resource_type: &str,
        resource_id: Uuid,
        season: Option<i32>,
        next: Option<DateTime<Utc>>,
        first: Option<DateTime<Utc>>,
    ) {
        self.0.lock().unwrap().push(BackoffRow {
            resource_type: resource_type.to_owned(),
            resource_id,
            season_number: season,
            next_eligible_at: next,
            first_failed_at: first,
        });
    }

    fn has(&self, resource_type: &str, resource_id: Uuid, season: Option<i32>) -> bool {
        self.0.lock().unwrap().iter().any(|row| {
            row.resource_type == resource_type
                && row.resource_id == resource_id
                && row.season_number == season
        })
    }
}

#[async_trait]
impl UpgradeBackoffs for BackoffFixture {
    async fn backoff(
        &self,
        resource_type: &str,
        resource_id: Uuid,
        season_number: Option<i32>,
    ) -> Result<Option<UpgradeBackoff>, String> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .find(|row| {
                row.resource_type == resource_type
                    && row.resource_id == resource_id
                    && row.season_number == season_number
            })
            .map(|row| UpgradeBackoff {
                next_eligible_at: row.next_eligible_at,
                first_failed_at: row.first_failed_at,
            }))
    }

    async fn backing_off_ids(
        &self,
        resource_type: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<Uuid>, String> {
        let mut ids: Vec<Uuid> = self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|row| row.resource_type == resource_type)
            .filter(|row| row.next_eligible_at.is_some_and(|at| at > now))
            .map(|row| row.resource_id)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        Ok(ids)
    }

    async fn given_up_ids(
        &self,
        resource_type: &str,
        cutoff: DateTime<Utc>,
    ) -> Result<Vec<Uuid>, String> {
        let mut ids: Vec<Uuid> = self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|row| row.resource_type == resource_type)
            .filter(|row| row.first_failed_at.is_some_and(|first| first < cutoff))
            .map(|row| row.resource_id)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        Ok(ids)
    }

    async fn clear_language_backoffs(
        &self,
        media_item_id: Uuid,
        episode_ids: &[Uuid],
    ) -> Result<(), String> {
        self.0.lock().unwrap().retain(|row| {
            let item_bucket = matches!(
                row.resource_type.as_str(),
                "movie_language_upgrade" | "season_language_upgrade"
            ) && row.resource_id == media_item_id;
            let episode_bucket = row.resource_type == "episode_language_upgrade"
                && episode_ids.contains(&row.resource_id);
            !(item_bucket || episode_bucket)
        });
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct DownloadState {
    occupying_items: HashSet<Uuid>,
    occupying_episodes: HashSet<Uuid>,
    active_packs: HashSet<(Uuid, i32)>,
    downloads: HashMap<Uuid, UpgradeDownloadInfo>,
    blacklist_calls: Vec<(Uuid, Option<Uuid>)>,
    redundant_calls: Vec<(Uuid, Uuid)>,
    blacklist_result: bool,
}

impl Default for DownloadState {
    fn default() -> Self {
        Self {
            occupying_items: HashSet::new(),
            occupying_episodes: HashSet::new(),
            active_packs: HashSet::new(),
            downloads: HashMap::new(),
            blacklist_calls: Vec::new(),
            redundant_calls: Vec::new(),
            blacklist_result: true,
        }
    }
}

#[derive(Clone, Default)]
struct DownloadFixture(Arc<Mutex<DownloadState>>);

impl DownloadFixture {
    fn occupying_item(&self, id: Uuid) {
        self.0.lock().unwrap().occupying_items.insert(id);
    }

    fn active_pack(&self, media_item_id: Uuid, season: i32) {
        self.0
            .lock()
            .unwrap()
            .active_packs
            .insert((media_item_id, season));
    }

    fn add_download(&self, id: Uuid, title: &str, season_pack: bool) {
        self.0.lock().unwrap().downloads.insert(
            id,
            UpgradeDownloadInfo {
                title: Some(title.to_owned()),
                season_pack,
            },
        );
    }

    fn blacklist_calls(&self) -> Vec<(Uuid, Option<Uuid>)> {
        self.0.lock().unwrap().blacklist_calls.clone()
    }
}

#[async_trait]
impl UpgradeDownloads for DownloadFixture {
    async fn occupying_media_item_ids(&self) -> Result<HashSet<Uuid>, String> {
        Ok(self.0.lock().unwrap().occupying_items.clone())
    }

    async fn occupying_episode_ids(&self) -> Result<HashSet<Uuid>, String> {
        Ok(self.0.lock().unwrap().occupying_episodes.clone())
    }

    async fn episodes_in_active_season_packs(
        &self,
        episodes: &[EpisodeSeasonKey],
    ) -> Result<HashSet<Uuid>, String> {
        let packs = self.0.lock().unwrap().active_packs.clone();
        Ok(episodes
            .iter()
            .filter(|episode| packs.contains(&(episode.media_item_id, episode.season_number)))
            .map(|episode| episode.episode_id)
            .collect())
    }

    async fn upgrade_download(
        &self,
        download_id: Uuid,
    ) -> Result<Option<UpgradeDownloadInfo>, String> {
        Ok(self.0.lock().unwrap().downloads.get(&download_id).cloned())
    }

    async fn blacklist_upgrade_release(
        &self,
        download_id: Uuid,
        media_file_id: Option<Uuid>,
    ) -> Result<bool, String> {
        let mut state = self.0.lock().unwrap();
        let season_pack = state
            .downloads
            .get(&download_id)
            .is_some_and(|info| info.season_pack);
        state.blacklist_calls.push((download_id, media_file_id));
        if season_pack {
            return Ok(false);
        }
        Ok(state.blacklist_result)
    }

    async fn blacklist_redundant_upgrade(
        &self,
        download_id: Uuid,
        target_media_file_id: Uuid,
    ) -> Result<bool, String> {
        let mut state = self.0.lock().unwrap();
        state
            .redundant_calls
            .push((download_id, target_media_file_id));
        let season_pack = state
            .downloads
            .get(&download_id)
            .is_some_and(|info| info.season_pack);
        Ok(!season_pack && state.blacklist_result)
    }
}

#[derive(Default)]
struct RecordingNotifier(Mutex<Vec<Option<String>>>);

#[async_trait]
impl MediaServerNotifier for RecordingNotifier {
    async fn notify_all(&self, path: Option<&str>) -> Result<(), String> {
        self.0.lock().unwrap().push(path.map(str::to_owned));
        Ok(())
    }
}

struct TestJobsFactory;

impl UpgradeJobFactory for TestJobsFactory {
    fn sweep_job(&self, args: Value) -> NewJob {
        NewJob::new("Mydia.Jobs.UpgradeSweep", args)
            .queue("search")
            .max_attempts(3)
    }

    fn finalize_job(&self, args: Value) -> NewJob {
        NewJob::new("Mydia.Jobs.UpgradeFinalize", args)
            .queue("media")
            .max_attempts(5)
    }
}

struct Rig {
    _test_db: TestDb,
    db: Db,
    events: EventBus,
    quality: Arc<QualityService>,
    downloads: DownloadFixture,
    backoffs: BackoffFixture,
    notifier: Arc<RecordingNotifier>,
    jobs: Arc<Jobs>,
    library: Library,
}

async fn make_rig(backend: mydia_db::Backend) -> Rig {
    let test_db = TestDb::migrated(backend).await;
    let db = test_db.db().clone();
    let clock = Arc::new(FixedClock::new(now()));
    let events = EventBus::new(64);
    let config = config_for(&db).await;
    let quality = Arc::new(QualityService::new(
        db.clone(),
        config.clone(),
        events.clone(),
        clock.clone(),
    ));
    let directory: Arc<dyn mydia_quality::QualityDirectory> = quality.clone();
    let downloads = DownloadFixture::default();
    let backoffs = BackoffFixture::default();
    let notifier = Arc::new(RecordingNotifier::default());
    let jobs = Arc::new(Jobs::new(db.clone(), clock.clone()));
    let library = Library::from_parts(db.clone(), clock.clone(), events.clone(), &config)
        .with_quality_directory(directory)
        .with_upgrade_downloads(Arc::new(downloads.clone()))
        .with_upgrade_backoffs(Arc::new(backoffs.clone()))
        .with_upgrade_jobs(Arc::new(TestJobsFactory))
        .with_jobs(jobs.clone())
        .with_media_server_notifier(notifier.clone());
    Rig {
        _test_db: test_db,
        db,
        events,
        quality,
        downloads,
        backoffs,
        notifier,
        jobs,
        library,
    }
}

impl Rig {
    async fn profile(
        &self,
        upgrades_allowed: bool,
        cutoff: Option<i32>,
        margin: Option<i32>,
    ) -> Uuid {
        make_profile(
            &self.quality,
            &format!("Profile {}", Uuid::new_v4()),
            upgrades_allowed,
            cutoff,
            margin,
        )
        .await
    }
}

async fn exec(db: &Db, sql: &str) {
    execute_all(db, &[sql]).await;
}

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors the Elixir fixture attributes"
)]
async fn insert_item(
    db: &Db,
    id: Uuid,
    kind: &str,
    title: &str,
    profile_id: Option<Uuid>,
    monitored: bool,
    metadata: Option<Value>,
    download_audio_language: Option<&str>,
    last_check: Option<&str>,
    last_language_check: Option<&str>,
) {
    let metadata = metadata.map(|value| value.to_string());
    exec(
        db,
        &format!(
            "INSERT INTO media_items (id, type, title, monitored, quality_profile_id, metadata, \
             download_audio_language, last_upgrade_check_at, last_language_check_at, \
             inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', {}, {}, {}, {}, {}, {}, {}, '{TS}', '{TS}')",
            sql_text(title),
            sql_bool(monitored),
            sql_uuid(profile_id),
            sql_text_opt(metadata.as_deref()),
            sql_text_opt(download_audio_language),
            sql_text_opt(last_check),
            sql_text_opt(last_language_check),
        ),
    )
    .await;
}

fn sql_text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn sql_text_opt(value: Option<&str>) -> String {
    value.map_or("NULL".to_owned(), sql_text)
}

fn sql_uuid(id: Option<Uuid>) -> String {
    id.map_or("NULL".to_owned(), |id| format!("'{id}'"))
}

fn sql_bool(value: bool) -> &'static str {
    if value { "TRUE" } else { "FALSE" }
}

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors the Elixir fixture attributes"
)]
async fn insert_episode(
    db: &Db,
    id: Uuid,
    show_id: Uuid,
    season: i32,
    episode: i32,
    monitored: bool,
    last_check: Option<&str>,
    last_language_check: Option<&str>,
) {
    exec(
        db,
        &format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, monitored, \
             last_upgrade_check_at, last_language_check_at, inserted_at, updated_at) \
             VALUES ('{id}', '{show_id}', {season}, {episode}, {}, {}, {}, '{TS}', '{TS}')",
            sql_bool(monitored),
            sql_text_opt(last_check),
            sql_text_opt(last_language_check),
        ),
    )
    .await;
}

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors the Elixir fixture attributes"
)]
async fn insert_file(
    db: &Db,
    id: Uuid,
    movie_id: Option<Uuid>,
    episode_id: Option<Uuid>,
    resolution: Option<&str>,
    codec: Option<&str>,
    audio_codec: Option<&str>,
    metadata: Option<Value>,
    analyzed: bool,
    trashed: bool,
    extra: bool,
    supersedes: Option<Uuid>,
    size: Option<i64>,
) {
    let metadata = metadata.map(|value| value.to_string());
    let analyzed_at = if analyzed {
        sql_text(TS)
    } else {
        "NULL".to_owned()
    };
    let trashed_at = if trashed {
        sql_text(TS)
    } else {
        "NULL".to_owned()
    };
    let extra_kind = if extra {
        sql_text("trailer")
    } else {
        "NULL".to_owned()
    };
    exec(
        db,
        &format!(
            "INSERT INTO media_files (id, media_item_id, episode_id, library_path_id, relative_path, \
             size, resolution, codec, audio_codec, metadata, analyzed_at, trashed_at, extra_kind, \
             supersedes_media_file_id, inserted_at, updated_at) \
             VALUES ('{id}', {}, {}, NULL, 'f/{id}.mkv', {}, {}, {}, {}, {}, {analyzed_at}, \
             {trashed_at}, {extra_kind}, {}, '{TS}', '{TS}')",
            sql_uuid(movie_id),
            sql_uuid(episode_id),
            size.map_or("NULL".to_owned(), |size| size.to_string()),
            sql_text_opt(resolution),
            sql_text_opt(codec),
            sql_text_opt(audio_codec),
            sql_text_opt(metadata.as_deref()),
            sql_uuid(supersedes),
        ),
    )
    .await;
}

async fn link_episode(db: &Db, file_id: Uuid, episode_id: Uuid) {
    exec(
        db,
        &format!(
            "INSERT INTO media_file_episodes (id, media_file_id, episode_id, inserted_at, updated_at) \
             VALUES ('{}', '{file_id}', '{episode_id}', '{TS}', '{TS}')",
            Uuid::new_v4()
        ),
    )
    .await;
}

fn quality_metadata(audio: &str) -> Value {
    json!({"audio_codec_raw": audio})
}

fn language_metadata(languages: &[&str]) -> Value {
    json!({
        "streams": languages
            .iter()
            .enumerate()
            .map(|(index, language)| json!({"index": index + 1, "type": "audio", "language": language}))
            .collect::<Vec<_>>()
    })
}

fn base_metadata(original_language: &str) -> Value {
    json!({"original_language": original_language})
}

async fn movie_with_file(
    rig: &Rig,
    profile: Uuid,
    resolution: &str,
    metadata: Option<Value>,
    audio: &str,
    analyzed: bool,
) -> (Uuid, Uuid) {
    let movie = Uuid::new_v4();
    insert_item(
        &rig.db,
        movie,
        "movie",
        "Paper Lantern Club",
        Some(profile),
        true,
        Some(base_metadata("ja")),
        None,
        None,
        None,
    )
    .await;
    let file = Uuid::new_v4();
    insert_file(
        &rig.db,
        file,
        Some(movie),
        None,
        Some(resolution),
        Some("h264"),
        Some("aac"),
        metadata.or_else(|| Some(quality_metadata(audio))),
        analyzed,
        false,
        false,
        None,
        Some(2 * 1024 * 1024 * 1024),
    )
    .await;
    (movie, file)
}

async fn language_movie(rig: &Rig, profile: Uuid, shown_audio: &[&str]) -> (Uuid, Uuid) {
    let movie = Uuid::new_v4();
    insert_item(
        &rig.db,
        movie,
        "movie",
        "Paper Lantern Club",
        Some(profile),
        true,
        Some(base_metadata("ja")),
        None,
        None,
        None,
    )
    .await;
    let file = Uuid::new_v4();
    insert_file(
        &rig.db,
        file,
        Some(movie),
        None,
        Some("1080p"),
        Some("h264"),
        Some("aac"),
        Some(language_metadata(shown_audio)),
        true,
        false,
        false,
        None,
        Some(2 * 1024 * 1024 * 1024),
    )
    .await;
    (movie, file)
}

#[test]
fn upgrade_policy_matches_elixir() {
    let original_ja = Some(r#"{"original_language":"ja"}"#);
    let server = upgrade_policy_with_server(original_ja, None, Some("original"));
    assert_eq!(server.languages, vec!["ja", "en"]);
    let english_server = upgrade_policy_with_server(original_ja, None, Some("en"));
    assert_eq!(english_server.languages, vec!["en", "ja"]);
    let show_fr = upgrade_policy_with_server(original_ja, Some("fr"), Some("original"));
    assert_eq!(show_fr.languages, vec!["fr", "ja"]);
    assert_eq!(
        upgrade_policy_with_server(original_ja, None, None).languages,
        Vec::<String>::new()
    );

    let spoken = Some(r#"{"original_language":"en","spoken_languages":["de","pl"]}"#);
    let policy = upgrade_policy_with_server(spoken, None, Some("original"));
    assert_eq!(policy.languages, vec!["en", "de", "pl"]);
    assert!(!mydia_quality::gap(
        Some(&policy),
        &mydia_quality::FileLanguages::Known(vec!["de".to_owned()])
    ));

    let codes = Some(r#"{"original_language":"en","spoken_languages":["ger","pol"]}"#);
    assert_eq!(
        upgrade_policy_with_server(codes, None, Some("original")).languages,
        vec!["en", "de", "pl"]
    );
    let original_spoken = Some(r#"{"original_language":"en","spoken_languages":["en","zh"]}"#);
    let policy = upgrade_policy_with_server(original_spoken, None, Some("original"));
    assert_eq!(policy.languages, vec!["en"]);
    assert!(mydia_quality::gap(
        Some(&policy),
        &mydia_quality::FileLanguages::Known(vec!["zh".to_owned()])
    ));
    let override_choice = upgrade_policy_with_server(spoken, Some("en"), Some("original"));
    assert_eq!(override_choice.languages, vec!["en"]);
    for metadata in [
        r#"{"original_language":"en"}"#,
        r#"{"original_language":"en","spoken_languages":[]}"#,
        r#"{"original_language":"en","spoken_languages":[null,"und"]}"#,
    ] {
        assert_eq!(
            upgrade_policy_with_server(Some(metadata), None, Some("original")).languages,
            vec!["en"]
        );
    }
    let no_original = Some(r#"{"spoken_languages":["de"]}"#);
    assert_eq!(
        upgrade_policy_with_server(no_original, None, Some("fr")).languages,
        vec!["fr", "en"]
    );
}

#[tokio::test]
async fn eligible_movies_orders_filters_and_overfetches() {
    for backend in backends() {
        let rig = make_rig(backend).await;
        let profile = rig.profile(true, Some(80), Some(5)).await;
        let good = rig.profile(true, Some(100), Some(5)).await;

        // Below-cutoff candidate, never checked (sorts first).
        let (movie, _file) = movie_with_file(&rig, profile, "720p", None, "AAC Stereo", true).await;
        // Never analyzed: excluded.
        let (_unanalyzed, _) =
            movie_with_file(&rig, profile, "720p", None, "AAC Stereo", false).await;
        // Occupying download: excluded.
        let (occupied, _) = movie_with_file(&rig, profile, "720p", None, "AAC Stereo", true).await;
        rig.downloads.occupying_item(occupied);
        // Upgrade backoff suppresses; missing-file backoff on the same movie does not.
        let (backed_off, _) =
            movie_with_file(&rig, profile, "720p", None, "AAC Stereo", true).await;
        rig.backoffs.record("movie_upgrade", backed_off, None);
        let (fileless_backoff, _) =
            movie_with_file(&rig, profile, "720p", None, "AAC Stereo", true).await;
        rig.backoffs.record("movie", fileless_backoff, None);

        // Checked timestamps push candidates behind never-checked ones.
        insert_item(
            &rig.db,
            good,
            "movie",
            "Already Good",
            Some(good),
            true,
            Some(base_metadata("en")),
            None,
            Some(TS),
            None,
        )
        .await;
        let _ = movie;
        let found = rig.library.eligible_movies(10).await.unwrap();
        assert!(found.iter().any(|c| c.media_item_id == fileless_backoff));
        assert!(!found.iter().any(|c| c.media_item_id == occupied));
        assert!(!found.iter().any(|c| c.media_item_id == backed_off));

        assert_eq!(
            rig.library.eligible_movies(1).await.unwrap().len(),
            1,
            "respects limit"
        );

        // Overfetch pulls a below-cutoff candidate even behind an above-cutoff
        // neighbor ahead in staleness order.
        let rig2 = make_rig(backend).await;
        let up = rig2.profile(true, Some(80), Some(5)).await;
        let above = Uuid::new_v4();
        insert_item(
            &rig2.db,
            above,
            "movie",
            "Already Good",
            Some(up),
            true,
            Some(base_metadata("en")),
            None,
            None,
            None,
        )
        .await;
        let above_file = Uuid::new_v4();
        insert_file(
            &rig2.db,
            above_file,
            Some(above),
            None,
            Some("2160p"),
            Some("hevc"),
            Some("eac3"),
            Some(json!({"audio_codec_raw": "EAC3 5.1", "source": "BluRay"})),
            true,
            false,
            false,
            None,
            Some(2 * 1024 * 1024 * 1024),
        )
        .await;
        let (needs, needs_file) =
            movie_with_file(&rig2, up, "480p", None, "AAC Stereo", true).await;
        exec(
            &rig2.db,
            &format!("UPDATE media_items SET last_upgrade_check_at = '{TS}' WHERE id = '{needs}'"),
        )
        .await;
        let candidates = rig2.library.eligible_movies(1).await.unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].media_item_id, needs);
        assert_eq!(candidates[0].media_file_id, needs_file);
        assert_eq!(candidates[0].reasons, vec![UpgradeReason::Quality]);
    }
}

#[tokio::test]
async fn eligible_episodes_filters_seasons_and_keeps_whole_season() {
    for backend in backends() {
        let rig = make_rig(backend).await;
        let profile = rig.profile(true, Some(100), Some(5)).await;
        let show = Uuid::new_v4();
        insert_item(
            &rig.db,
            show,
            "tv_show",
            "Kaiju Garden",
            Some(profile),
            true,
            Some(base_metadata("ja")),
            None,
            None,
            None,
        )
        .await;
        let episode = Uuid::new_v4();
        insert_episode(&rig.db, episode, show, 1, 1, true, None, None).await;
        let file = Uuid::new_v4();
        insert_file(
            &rig.db,
            file,
            None,
            Some(episode),
            Some("720p"),
            Some("h264"),
            Some("aac"),
            Some(quality_metadata("AAC Stereo")),
            true,
            false,
            false,
            None,
            Some(2 * 1024 * 1024 * 1024),
        )
        .await;
        link_episode(&rig.db, file, episode).await;

        let candidates = rig.library.eligible_episodes(10).await.unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].episode_id, Some(episode));
        assert_eq!(candidates[0].media_item_id, show);
        assert_eq!(candidates[0].season_number, Some(1));
        assert!(candidates[0].score.is_finite());

        // An active season pack hides its season, not another one.
        rig.downloads.active_pack(show, 1);
        assert!(rig.library.eligible_episodes(10).await.unwrap().is_empty());
        rig.downloads.active_pack(show, 2);
        rig.downloads
            .0
            .lock()
            .unwrap()
            .active_packs
            .remove(&(show, 1));
        assert_eq!(rig.library.eligible_episodes(10).await.unwrap().len(), 1);

        // `limit` sizes the over-fetch page only; all 12 x 5 = 60? With
        // limit 2 the page is 10 raw rows, so 10 candidates come back.
        let rig2 = make_rig(backend).await;
        let profile2 = rig2.profile(true, Some(100), Some(5)).await;
        let show2 = Uuid::new_v4();
        insert_item(
            &rig2.db,
            show2,
            "tv_show",
            "Kaiju Garden",
            Some(profile2),
            true,
            Some(base_metadata("ja")),
            None,
            None,
            None,
        )
        .await;
        for number in 1..=12 {
            let ep = Uuid::new_v4();
            insert_episode(&rig2.db, ep, show2, 1, number, true, None, None).await;
            let f = Uuid::new_v4();
            insert_file(
                &rig2.db,
                f,
                None,
                Some(ep),
                Some("720p"),
                Some("h264"),
                Some("aac"),
                Some(quality_metadata("AAC Stereo")),
                true,
                false,
                false,
                None,
                Some(100),
            )
            .await;
            link_episode(&rig2.db, f, ep).await;
        }
        assert_eq!(rig2.library.eligible_episodes(2).await.unwrap().len(), 10);

        // Unanalyzed and trashed files are excluded; a plain "episode"
        // backoff does not suppress the upgrade bucket.
        let ep_backoff = Uuid::new_v4();
        insert_episode(&rig2.db, ep_backoff, show2, 2, 1, true, None, None).await;
        let f = Uuid::new_v4();
        insert_file(
            &rig2.db,
            f,
            None,
            Some(ep_backoff),
            Some("720p"),
            Some("h264"),
            Some("aac"),
            Some(quality_metadata("AAC Stereo")),
            true,
            false,
            false,
            None,
            Some(100),
        )
        .await;
        link_episode(&rig2.db, f, ep_backoff).await;
        rig2.backoffs.record("episode", ep_backoff, None);
        // Need a smaller fixture to see it past the page truncation.
        let rig3 = make_rig(backend).await;
        let p3 = rig3.profile(true, Some(100), Some(5)).await;
        let show3 = Uuid::new_v4();
        insert_item(
            &rig3.db,
            show3,
            "tv_show",
            "Show",
            Some(p3),
            true,
            Some(base_metadata("ja")),
            None,
            None,
            None,
        )
        .await;
        let ep3 = Uuid::new_v4();
        insert_episode(&rig3.db, ep3, show3, 1, 1, true, None, None).await;
        let f3 = Uuid::new_v4();
        insert_file(
            &rig3.db,
            f3,
            None,
            Some(ep3),
            Some("720p"),
            Some("h264"),
            Some("aac"),
            Some(quality_metadata("AAC Stereo")),
            true,
            false,
            false,
            None,
            Some(100),
        )
        .await;
        link_episode(&rig3.db, f3, ep3).await;
        rig3.backoffs.record("episode", ep3, None);
        assert_eq!(rig3.library.eligible_episodes(10).await.unwrap().len(), 1);
        rig3.backoffs.record("episode_upgrade", ep3, None);
        assert!(rig3.library.eligible_episodes(10).await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn language_eligibility_backoff_give_up_scope_and_stamping() {
    for backend in backends() {
        let rig = make_rig(backend).await;
        let profile = rig.profile(false, None, None).await; // upgrades off doesn't matter
        let (italian, italian_file) = language_movie(&rig, profile, &["ita"]).await;
        let (japanese, _) = language_movie(&rig, profile, &["jpn"]).await;
        let (english, _) = language_movie(&rig, profile, &["eng"]).await;
        let (untagged, _) = language_movie(&rig, profile, &["und"]).await;

        let candidates = rig
            .library
            .language_eligible_movies(10, None)
            .await
            .unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].media_item_id, italian);
        assert_eq!(candidates[0].media_file_id, italian_file);
        assert_eq!(candidates[0].reasons, vec![UpgradeReason::Language]);
        assert!(!candidates.iter().any(|c| c.media_item_id == untagged));

        // Clean rows stamped, candidate left for the sweep.
        let stamped = item_last_language(&rig.db, english).await;
        assert!(stamped.is_some());
        let unstamped = item_last_language(&rig.db, italian).await;
        assert!(unstamped.is_none());

        // A quality backoff does not suppress language; language backoff
        // does; 91-day-old language failure is given up, 10-day-old is not.
        rig.backoffs.record("movie_upgrade", italian, None);
        assert!(
            rig.library
                .language_eligible_movies(10, Some(italian))
                .await
                .unwrap()
                .len()
                == 1
        );
        let _ = japanese;
        let stale = Uuid::new_v4();
        insert_item(
            &rig.db,
            stale,
            "movie",
            "Stale",
            Some(profile),
            true,
            Some(base_metadata("ja")),
            None,
            None,
            None,
        )
        .await;
        let stale_file = Uuid::new_v4();
        insert_file(
            &rig.db,
            stale_file,
            Some(stale),
            None,
            Some("1080p"),
            Some("h264"),
            Some("aac"),
            Some(language_metadata(&["ita"])),
            true,
            false,
            false,
            None,
            Some(100),
        )
        .await;
        let recent = Uuid::new_v4();
        insert_item(
            &rig.db,
            recent,
            "movie",
            "Recent",
            Some(profile),
            true,
            Some(base_metadata("ja")),
            None,
            None,
            None,
        )
        .await;
        let recent_file = Uuid::new_v4();
        insert_file(
            &rig.db,
            recent_file,
            Some(recent),
            None,
            Some("1080p"),
            Some("h264"),
            Some("aac"),
            Some(language_metadata(&["ita"])),
            true,
            false,
            false,
            None,
            Some(100),
        )
        .await;
        let now_sec = now().trunc_subsecs(0);
        rig.backoffs.insert(
            "movie_language_upgrade",
            stale,
            None,
            None,
            Some(now_sec - chrono::Duration::days(91)),
        );
        rig.backoffs.insert(
            "movie_language_upgrade",
            recent,
            None,
            None,
            Some(now_sec - chrono::Duration::days(10)),
        );
        let found = rig
            .library
            .language_eligible_movies(10, Some(stale))
            .await
            .unwrap();
        assert!(found.is_empty());
        assert!(
            !rig.library
                .bucket_open(ReasonKind::Movie, UpgradeReason::Language, stale, None)
                .await
                .unwrap()
        );
        assert!(
            rig.library
                .bucket_open(ReasonKind::Movie, UpgradeReason::Language, recent, None)
                .await
                .unwrap()
        );
        assert!(
            rig.library
                .bucket_open(ReasonKind::Movie, UpgradeReason::Quality, stale, None)
                .await
                .unwrap()
        );
        assert_eq!(
            rig.library
                .language_eligible_movies(10, Some(recent))
                .await
                .unwrap()
                .len(),
            1
        );

        // Episodes: show override requests its first language; server
        // default leaves an English episode of a Japanese show alone.
        let show = Uuid::new_v4();
        insert_item(
            &rig.db,
            show,
            "tv_show",
            "Kaiju Garden",
            Some(profile),
            true,
            Some(base_metadata("ja")),
            Some("en"),
            None,
            None,
        )
        .await;
        let missing = Uuid::new_v4();
        insert_episode(&rig.db, missing, show, 1, 1, true, None, None).await;
        let missing_file = Uuid::new_v4();
        insert_file(
            &rig.db,
            missing_file,
            None,
            Some(missing),
            Some("1080p"),
            Some("h264"),
            Some("aac"),
            Some(language_metadata(&["jpn"])),
            true,
            false,
            false,
            None,
            Some(100),
        )
        .await;
        link_episode(&rig.db, missing_file, missing).await;
        let dual = Uuid::new_v4();
        insert_episode(&rig.db, dual, show, 1, 2, true, None, None).await;
        let dual_file = Uuid::new_v4();
        insert_file(
            &rig.db,
            dual_file,
            None,
            Some(dual),
            Some("1080p"),
            Some("h264"),
            Some("aac"),
            Some(language_metadata(&["jpn", "eng"])),
            true,
            false,
            false,
            None,
            Some(100),
        )
        .await;
        link_episode(&rig.db, dual_file, dual).await;
        let eps = rig
            .library
            .language_eligible_episodes(10, None)
            .await
            .unwrap();
        assert_eq!(eps.len(), 1);
        assert_eq!(eps[0].episode_id, Some(missing));

        // Server default (original) on a Japanese show accepts English.
        let show2 = Uuid::new_v4();
        insert_item(
            &rig.db,
            show2,
            "tv_show",
            "Kaiju Garden",
            Some(profile),
            true,
            Some(base_metadata("ja")),
            None,
            None,
            None,
        )
        .await;
        let english_ep = Uuid::new_v4();
        insert_episode(&rig.db, english_ep, show2, 1, 1, true, None, None).await;
        let english_file = Uuid::new_v4();
        insert_file(
            &rig.db,
            english_file,
            None,
            Some(english_ep),
            Some("1080p"),
            Some("h264"),
            Some("aac"),
            Some(language_metadata(&["eng"])),
            true,
            false,
            false,
            None,
            Some(100),
        )
        .await;
        link_episode(&rig.db, english_file, english_ep).await;
        let russian_ep = Uuid::new_v4();
        insert_episode(&rig.db, russian_ep, show2, 1, 2, true, None, None).await;
        let russian_file = Uuid::new_v4();
        insert_file(
            &rig.db,
            russian_file,
            None,
            Some(russian_ep),
            Some("1080p"),
            Some("h264"),
            Some("aac"),
            Some(language_metadata(&["rus"])),
            true,
            false,
            false,
            None,
            Some(100),
        )
        .await;
        link_episode(&rig.db, russian_file, russian_ep).await;
        let eps2 = rig
            .library
            .language_eligible_episodes(10, None)
            .await
            .unwrap();
        assert!(eps2.iter().any(|c| c.episode_id == Some(russian_ep)));
        assert!(eps2.iter().any(|c| c.episode_id == Some(missing)));

        assert_eq!(
            rig.library
                .language_eligible_episodes(10, Some(show2))
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(
            rig.library
                .language_eligible_episodes(10, Some(show))
                .await
                .unwrap()
                .iter()
                .all(|c| c.media_item_id == show)
        );
    }
}

#[tokio::test]
async fn merge_candidates_interleaves_and_unions_reasons() {
    let mk = |id: Uuid, reasons: Vec<UpgradeReason>| UpgradeCandidate {
        media_item_id: id,
        episode_id: None,
        season_number: None,
        media_file_id: Uuid::new_v4(),
        score: 1.0,
        reasons,
    };
    let q1 = Uuid::new_v4();
    let both = Uuid::new_v4();
    let q2 = Uuid::new_v4();
    let l1 = Uuid::new_v4();
    let mut quality = vec![mk(q1, vec![]), mk(both, vec![]), mk(q2, vec![])];
    quality[0].media_item_id = q1;
    let language = vec![
        mk(l1, vec![UpgradeReason::Language]),
        mk(both, vec![UpgradeReason::Language]),
    ];
    let merged = Library::merge_candidates(quality, language, |candidate| candidate.media_item_id);
    let ids: Vec<Uuid> = merged.iter().map(|c| c.media_item_id).collect();
    assert_eq!(ids, vec![q1, l1, both, q2]);
    let both = merged.iter().find(|c| c.media_item_id == both).unwrap();
    assert_eq!(
        both.reasons,
        vec![UpgradeReason::Quality, UpgradeReason::Language]
    );
    assert_eq!(
        merged
            .iter()
            .find(|c| c.media_item_id == q1)
            .unwrap()
            .reasons,
        vec![UpgradeReason::Quality]
    );
}

/// Elixir's `Enum.max_by/2` keeps the first of equal scores, and its query
/// has no order, so the file stored first wins.
#[tokio::test]
async fn equal_scores_keep_the_file_stored_first() {
    for backend in backends() {
        let rig = make_rig(backend).await;
        let profile = rig.profile(true, Some(100), Some(5)).await;
        let movie = Uuid::new_v4();
        insert_item(
            &rig.db,
            movie,
            "movie",
            "Paper Lanterns",
            Some(profile),
            true,
            Some(base_metadata("en")),
            None,
            None,
            None,
        )
        .await;
        let (first, second) = (Uuid::max(), Uuid::from_u128(1));
        for id in [first, second] {
            insert_file(
                &rig.db,
                id,
                Some(movie),
                None,
                Some("1080p"),
                Some("h264"),
                Some("aac"),
                Some(quality_metadata("AAC Stereo")),
                true,
                false,
                false,
                None,
                Some(100),
            )
            .await;
        }
        exec(
            &rig.db,
            &format!(
                "UPDATE media_files SET inserted_at = '2020-01-01T00:00:00Z' WHERE id = '{first}'"
            ),
        )
        .await;
        assert_eq!(
            rig.library
                .current_best_file_id(Some(movie), None)
                .await
                .unwrap(),
            Some(first),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn current_best_file_id_and_audio_preference_changed() {
    for backend in backends() {
        let rig = make_rig(backend).await;
        let profile = rig.profile(true, Some(100), Some(5)).await;
        let (movie, better_file) =
            movie_with_file(&rig, profile, "2160p", None, "AAC Stereo", true).await;
        let lower = Uuid::new_v4();
        insert_file(
            &rig.db,
            lower,
            Some(movie),
            None,
            Some("480p"),
            Some("h264"),
            Some("aac"),
            Some(quality_metadata("AAC Stereo")),
            true,
            false,
            false,
            None,
            Some(100),
        )
        .await;
        assert_eq!(
            rig.library
                .current_best_file_id(Some(movie), None)
                .await
                .unwrap(),
            Some(better_file)
        );
        // No files at all -> None.
        let empty_movie = Uuid::new_v4();
        insert_item(
            &rig.db,
            empty_movie,
            "movie",
            "Empty",
            Some(profile),
            true,
            Some(base_metadata("en")),
            None,
            None,
            None,
        )
        .await;
        assert_eq!(
            rig.library
                .current_best_file_id(Some(empty_movie), None)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            rig.library.current_best_file_id(None, None).await.unwrap(),
            None
        );

        // Show / episode pair.
        let show = Uuid::new_v4();
        insert_item(
            &rig.db,
            show,
            "tv_show",
            "Kaiju Garden",
            Some(profile),
            true,
            Some(base_metadata("ja")),
            Some("en"),
            None,
            None,
        )
        .await;
        let ep = Uuid::new_v4();
        insert_episode(&rig.db, ep, show, 1, 1, true, None, None).await;
        let ep_file = Uuid::new_v4();
        insert_file(
            &rig.db,
            ep_file,
            None,
            Some(ep),
            Some("1080p"),
            Some("h264"),
            Some("aac"),
            Some(language_metadata(&["jpn"])),
            true,
            false,
            false,
            None,
            Some(100),
        )
        .await;
        link_episode(&rig.db, ep_file, ep).await;
        assert_eq!(
            rig.library
                .current_best_file_id(None, Some(ep))
                .await
                .unwrap(),
            Some(ep_file)
        );
        // Trashed or unanalyzed files never win.
        exec(
            &rig.db,
            &format!("UPDATE media_files SET trashed_at = '{TS}' WHERE id = '{ep_file}'"),
        )
        .await;
        assert_eq!(
            rig.library
                .current_best_file_id(None, Some(ep))
                .await
                .unwrap(),
            None
        );

        // audio_preference_changed forgets language stamps/backoff and
        // queues a scoped sweep, leaving quality backoff alone.
        exec(
            &rig.db,
            &format!("UPDATE media_items SET last_language_check_at = '{TS}' WHERE id = '{show}'"),
        )
        .await;
        exec(
            &rig.db,
            &format!("UPDATE episodes SET last_language_check_at = '{TS}' WHERE id = '{ep}'"),
        )
        .await;
        rig.backoffs.record("episode_language_upgrade", ep, None);
        rig.backoffs
            .record("season_language_upgrade", show, Some(1));
        rig.backoffs.record("episode_upgrade", ep, None);
        rig.library.audio_preference_changed(show).await.unwrap();
        assert!(item_last_language(&rig.db, show).await.is_none());
        assert!(episode_last_language(&rig.db, ep).await.is_none());
        assert!(!rig.backoffs.has("episode_language_upgrade", ep, None));
        assert!(!rig.backoffs.has("season_language_upgrade", show, Some(1)));
        assert!(rig.backoffs.has("episode_upgrade", ep, None));
        let (worker, args) = job_rows(&rig.db).await.pop().unwrap();
        assert_eq!(worker, "Mydia.Jobs.UpgradeSweep");
        assert_eq!(args["media_item_id"], show.to_string());
        let _ = rig.jobs;
    }
}

struct FinalizePair {
    show: Uuid,
    episode: Uuid,
    old: Uuid,
    new: Uuid,
    download: Uuid,
}

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors the Elixir fixture options"
)]
async fn finalize_pair(
    rig: &Rig,
    old_resolution: &str,
    new_resolution: &str,
    margin: Option<i32>,
    upgrades_allowed: bool,
    old_audio: &[&str],
    new_audio: &[&str],
    override_language: Option<&str>,
    release_title: Option<&str>,
    season_pack: bool,
) -> FinalizePair {
    let profile = rig
        .profile(upgrades_allowed, Some(100), Some(margin.unwrap_or(5)))
        .await;
    let show = Uuid::new_v4();
    let mut metadata = base_metadata("ja");
    if let Some(override_language) = override_language {
        insert_item(
            &rig.db,
            show,
            "tv_show",
            "Kaiju Garden",
            Some(profile),
            true,
            Some(metadata),
            Some(override_language),
            None,
            None,
        )
        .await;
    } else {
        insert_item(
            &rig.db,
            show,
            "tv_show",
            "Kaiju Garden",
            Some(profile),
            true,
            Some(metadata),
            None,
            None,
            None,
        )
        .await;
    }
    let episode = Uuid::new_v4();
    insert_episode(&rig.db, episode, show, 1, 1, true, None, None).await;
    let old = Uuid::new_v4();
    insert_file(
        &rig.db,
        old,
        None,
        Some(episode),
        Some(old_resolution),
        Some("h264"),
        Some("ac3"),
        Some(language_metadata(old_audio)),
        true,
        false,
        false,
        None,
        Some(4 * 1024 * 1024 * 1024),
    )
    .await;
    let download = Uuid::new_v4();
    let title = release_title.unwrap_or("Kaiju.Garden.S01E01.WEB-DL.x264-GRP");
    rig.downloads.add_download(download, title, season_pack);
    let mut new_metadata = language_metadata(new_audio);
    if let Some(map) = new_metadata.as_object_mut() {
        map.insert("imported_from_download_id".to_owned(), json!(download));
    }
    let new = Uuid::new_v4();
    insert_file(
        &rig.db,
        new,
        None,
        Some(episode),
        Some(new_resolution),
        Some("h264"),
        Some("ac3"),
        Some(new_metadata),
        true,
        false,
        false,
        Some(old),
        Some(4 * 1024 * 1024 * 1024),
    )
    .await;
    metadata = Value::Null;
    let _ = metadata;
    let _ = profile;
    FinalizePair {
        show,
        episode,
        old,
        new,
        download,
    }
}

async fn file_trashed(rig: &Rig, id: Uuid) -> (Option<String>, Option<String>, Option<String>) {
    let row = mydia_library::entities::media_files::Entity::find_by_id(mydia_db::types::DbUuid(id))
        .one(rig.db.conn())
        .await
        .unwrap()
        .unwrap();
    (
        row.trashed_at.map(|at| at.get().to_rfc3339()),
        row.trashed_reason.clone(),
        row.supersedes_media_file_id.map(|id| id.0.to_string()),
    )
}

fn analysis_result() -> mydia_library::analysis::FileAnalysisResult {
    mydia_library::analysis::FileAnalysisResult {
        resolution: Some("1080p".to_owned()),
        width: Some(1920),
        height: Some(1080),
        codec: Some("H.264 (High)".to_owned()),
        audio_codec: Some("AAC 2.0".to_owned()),
        bitrate: None,
        hdr: mydia_library::analysis::Hdr::default(),
        size: None,
        duration: Some(10.0),
        container: Some("mkv".to_owned()),
        streams: Vec::new(),
    }
}

async fn item_last_language(db: &Db, id: Uuid) -> Option<mydia_db::types::UtcSeconds> {
    use mydia_library::entities::media_items;
    media_items::Entity::find_by_id(mydia_db::types::DbUuid(id))
        .one(db.conn())
        .await
        .unwrap()
        .unwrap()
        .last_language_check_at
}

async fn episode_last_language(db: &Db, id: Uuid) -> Option<mydia_db::types::UtcSeconds> {
    use mydia_library::entities::episodes;
    episodes::Entity::find_by_id(mydia_db::types::DbUuid(id))
        .one(db.conn())
        .await
        .unwrap()
        .unwrap()
        .last_language_check_at
}

async fn job_rows(db: &Db) -> Vec<(String, Value)> {
    use sea_orm::ConnectionTrait as _;
    let rows = db
        .conn()
        .query_all_raw(sea_orm::Statement::from_string(
            db.conn().get_database_backend(),
            "SELECT worker, CAST(args AS TEXT) FROM oban_jobs ORDER BY id",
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

fn activity_records(
    rx: &mut tokio::sync::broadcast::Receiver<ActivityRecord>,
) -> Vec<ActivityRecord> {
    let mut out = Vec::new();
    while let Ok(record) = rx.try_recv() {
        out.push(record);
    }
    out
}

#[tokio::test]
async fn finalize_upgrade_matrix() {
    for backend in backends() {
        let rig = make_rig(backend).await;
        let mut rx = rig.events.subscribe::<ActivityRecord>();

        // 1. Genuinely better file: old trashed, new kept, pointer cleared,
        // activity recorded, media servers notified.
        let pair = finalize_pair(
            &rig,
            "720p",
            "4K",
            Some(5),
            true,
            &["jpn"],
            &["jpn"],
            None,
            None,
            false,
        )
        .await;
        assert_eq!(
            rig.library.finalize_upgrade(pair.new).await.unwrap(),
            FinalizeOutcome::Upgraded
        );
        let (old_trashed, old_reason, _) = file_trashed(&rig, pair.old).await;
        assert!(old_trashed.is_some());
        assert_eq!(old_reason.as_deref(), Some("upgraded"));
        let (new_trashed, _, pointer) = file_trashed(&rig, pair.new).await;
        assert!(new_trashed.is_none());
        assert!(pointer.is_none());
        let records = activity_records(&mut rx);
        let upgraded = records
            .iter()
            .find(|record| record.kind == "media_file.upgraded")
            .unwrap();
        assert_eq!(upgraded.category, "media");
        assert_eq!(upgraded.actor_type.as_deref(), Some("job"));
        assert_eq!(upgraded.actor_id.as_deref(), Some("upgrade_finalize"));
        assert_eq!(upgraded.resource_type.as_deref(), Some("episode"));
        assert_eq!(upgraded.resource_id, Some(pair.episode));
        assert_eq!(upgraded.severity, Severity::Info);
        assert!(upgraded.metadata["old_score"].is_number());
        assert!(upgraded.metadata["new_score"].is_number());
        assert!(
            upgraded.metadata["breakdown_delta"]
                .as_object()
                .is_some_and(|map| !map.is_empty())
        );
        assert_eq!(upgraded.metadata["reason"], "quality");
        assert!(!rig.notifier.0.lock().unwrap().is_empty());
        assert_eq!(
            rig.library.finalize_upgrade(pair.new).await.unwrap(),
            FinalizeOutcome::Noop
        );

        // 2. Release lied (worse score): new trashed, old kept, release
        // blacklisted, warning activity with blacklisted=true.
        let pair2 = finalize_pair(
            &rig,
            "4K",
            "720p",
            Some(5),
            true,
            &["jpn"],
            &["jpn"],
            None,
            None,
            false,
        )
        .await;
        assert_eq!(
            rig.library.finalize_upgrade(pair2.new).await.unwrap(),
            FinalizeOutcome::Rejected
        );
        let (old_trashed, _, _) = file_trashed(&rig, pair2.old).await;
        assert!(old_trashed.is_none());
        let (new_trashed, new_reason, pointer) = file_trashed(&rig, pair2.new).await;
        assert!(new_trashed.is_some());
        assert_eq!(new_reason.as_deref(), Some("upgrade_rejected"));
        assert!(pointer.is_none());
        assert!(
            rig.downloads
                .blacklist_calls()
                .contains(&(pair2.download, Some(pair2.new)))
        );
        let records = activity_records(&mut rx);
        let rejected = records
            .iter()
            .find(|record| record.kind == "media_file.upgrade_rejected")
            .unwrap();
        assert_eq!(rejected.severity, Severity::Warning);
        assert_eq!(rejected.metadata["blacklisted"], true);

        // 3. A season-pack rejection does not blacklist the pack.
        let pair3 = finalize_pair(
            &rig,
            "4K",
            "720p",
            Some(5),
            true,
            &["jpn"],
            &["jpn"],
            None,
            None,
            true,
        )
        .await;
        assert_eq!(
            rig.library.finalize_upgrade(pair3.new).await.unwrap(),
            FinalizeOutcome::Rejected
        );
        let records = activity_records(&mut rx);
        let rejected = records
            .iter()
            .find(|record| record.kind == "media_file.upgrade_rejected")
            .unwrap();
        assert_eq!(rejected.metadata["blacklisted"], false);

        // 4. Margin 0 rejects an identical score (no daily churn).
        let pair4 = finalize_pair(
            &rig,
            "1080p",
            "1080p",
            Some(0),
            true,
            &["jpn"],
            &["jpn"],
            None,
            None,
            false,
        )
        .await;
        assert_eq!(
            rig.library.finalize_upgrade(pair4.new).await.unwrap(),
            FinalizeOutcome::Rejected
        );

        // 5. New already trashed by someone else: never trash old, clear pointer.
        let pair5 = finalize_pair(
            &rig,
            "720p",
            "4K",
            Some(5),
            true,
            &["jpn"],
            &["jpn"],
            None,
            None,
            false,
        )
        .await;
        exec(
            &rig.db,
            &format!(
                "UPDATE media_files SET trashed_at = '{TS}' WHERE id = '{}'",
                pair5.new
            ),
        )
        .await;
        assert_eq!(
            rig.library.finalize_upgrade(pair5.new).await.unwrap(),
            FinalizeOutcome::Noop
        );
        assert!(file_trashed(&rig, pair5.old).await.0.is_none());
        assert!(file_trashed(&rig, pair5.new).await.2.is_none());
        let _ = activity_records(&mut rx);

        // 6. Old already trashed: orphaned, new kept as ordinary import.
        let pair6 = finalize_pair(
            &rig,
            "720p",
            "4K",
            Some(5),
            true,
            &["jpn"],
            &["jpn"],
            None,
            None,
            false,
        )
        .await;
        exec(
            &rig.db,
            &format!(
                "UPDATE media_files SET trashed_at = '{TS}' WHERE id = '{}'",
                pair6.old
            ),
        )
        .await;
        assert_eq!(
            rig.library.finalize_upgrade(pair6.new).await.unwrap(),
            FinalizeOutcome::Orphaned
        );
        assert!(file_trashed(&rig, pair6.new).await.0.is_none());
        assert!(file_trashed(&rig, pair6.new).await.2.is_none());

        // 7. Missing superseded row -> orphaned; pointer cleared.
        let pair7 = finalize_pair(
            &rig,
            "720p",
            "4K",
            Some(5),
            true,
            &["jpn"],
            &["jpn"],
            None,
            None,
            false,
        )
        .await;
        // Hard-deleting the superseded row nilifies the pointer through the
        // FK (`on_delete: :nilify_all`), landing on Noop before any lookup.
        exec(
            &rig.db,
            &format!("DELETE FROM media_files WHERE id = '{}'", pair7.old),
        )
        .await;
        assert_eq!(
            rig.library.finalize_upgrade(pair7.new).await.unwrap(),
            FinalizeOutcome::Noop
        );
        assert!(file_trashed(&rig, pair7.new).await.2.is_none());

        // 8. Unscorable (no quality profile): both untouched, pointer cleared,
        // job.failed activity recorded.
        let pair8 = finalize_pair(
            &rig,
            "720p",
            "4K",
            Some(5),
            true,
            &["jpn"],
            &["jpn"],
            None,
            None,
            false,
        )
        .await;
        exec(
            &rig.db,
            &format!(
                "UPDATE media_items SET quality_profile_id = NULL WHERE id = '{}'",
                pair8.show
            ),
        )
        .await;
        // Default profile might still resolve in this rig's quality service
        // (none seeded by default here), so this is unscorable.
        assert_eq!(
            rig.library.finalize_upgrade(pair8.new).await.unwrap(),
            FinalizeOutcome::Unscorable
        );
        assert!(file_trashed(&rig, pair8.old).await.0.is_none());
        assert!(file_trashed(&rig, pair8.new).await.0.is_none());
        assert!(file_trashed(&rig, pair8.new).await.2.is_none());
        let records = activity_records(&mut rx);
        let failed = records
            .iter()
            .find(|record| record.kind == "job.failed")
            .unwrap();
        assert_eq!(failed.actor_id.as_deref(), Some("upgrade_finalize"));
        assert_eq!(failed.severity, Severity::Error);
        assert_eq!(
            failed.metadata["media_file_id"],
            json!(pair8.new.to_string())
        );
        assert_eq!(failed.metadata["reason"], "no_quality_profile");

        // 9. Never analyzed file is unscorable too; no profile path.
        let pair9 = finalize_pair(
            &rig,
            "720p",
            "4K",
            Some(5),
            true,
            &["jpn"],
            &["jpn"],
            None,
            None,
            false,
        )
        .await;
        exec(
            &rig.db,
            &format!(
                "UPDATE media_files SET analyzed_at = NULL WHERE id = '{}'",
                pair9.old
            ),
        )
        .await;
        assert_eq!(
            rig.library.finalize_upgrade(pair9.new).await.unwrap(),
            FinalizeOutcome::Unscorable
        );

        // 10. Missing media file id is a noop.
        assert_eq!(
            rig.library.finalize_upgrade(Uuid::new_v4()).await.unwrap(),
            FinalizeOutcome::Noop
        );
        let _ = pair;
    }
}

#[tokio::test]
async fn finalize_upgrade_language_decisions() {
    for backend in backends() {
        let rig = make_rig(backend).await;
        let mut rx = rig.events.subscribe::<ActivityRecord>();

        // Show override en => a new dual-language file beats an old Japanese
        // one even when its quality scores lower.
        let pair = finalize_pair(
            &rig,
            "4K",
            "720p",
            Some(5),
            true,
            &["jpn"],
            &["eng", "jpn"],
            Some("en"),
            None,
            false,
        )
        .await;
        assert_eq!(
            rig.library.finalize_upgrade(pair.new).await.unwrap(),
            FinalizeOutcome::Upgraded
        );
        let records = activity_records(&mut rx);
        let upgraded = records
            .iter()
            .find(|r| r.kind == "media_file.upgraded")
            .unwrap();
        assert_eq!(upgraded.metadata["reason"], "language");
        assert_eq!(upgraded.metadata["old_audio_languages"], json!(["ja"]));
        assert_eq!(
            upgraded.metadata["new_audio_languages"],
            json!(["en", "ja"])
        );

        // Losing every preferred language rejects even when scoring higher.
        let pair2 = finalize_pair(
            &rig,
            "720p",
            "4K",
            Some(5),
            true,
            &["jpn"],
            &["ita"],
            None,
            None,
            false,
        )
        .await;
        assert_eq!(
            rig.library.finalize_upgrade(pair2.new).await.unwrap(),
            FinalizeOutcome::Rejected
        );
        let records = activity_records(&mut rx);
        let rejected = records
            .iter()
            .find(|r| r.kind == "media_file.upgrade_rejected")
            .unwrap();
        assert_eq!(rejected.metadata["reason"], "language");

        // Equal language rank falls back to quality margin.
        let pair3 = finalize_pair(
            &rig,
            "720p",
            "4K",
            Some(5),
            true,
            &["jpn"],
            &["jpn"],
            None,
            None,
            false,
        )
        .await;
        assert_eq!(
            rig.library.finalize_upgrade(pair3.new).await.unwrap(),
            FinalizeOutcome::Upgraded
        );
        let records = activity_records(&mut rx);
        let upgraded = records
            .iter()
            .find(|r| r.kind == "media_file.upgraded")
            .unwrap();
        assert_eq!(upgraded.metadata["reason"], "quality");

        // Equal language rank rejects when the profile no longer allows upgrades.
        let pair4 = finalize_pair(
            &rig,
            "720p",
            "4K",
            Some(5),
            false,
            &["jpn"],
            &["jpn"],
            None,
            None,
            false,
        )
        .await;
        assert_eq!(
            rig.library.finalize_upgrade(pair4.new).await.unwrap(),
            FinalizeOutcome::Rejected
        );
        let records = activity_records(&mut rx);
        let rejected = records
            .iter()
            .find(|r| r.kind == "media_file.upgrade_rejected")
            .unwrap();
        assert_eq!(rejected.metadata["reason"], "quality");

        // Untagged new audio falls back to the release title; a known English
        // Dub upgrades under the show's en override.
        let pair5 = finalize_pair(
            &rig,
            "4K",
            "720p",
            Some(5),
            true,
            &["jpn"],
            &["und"],
            Some("en"),
            Some("Kaiju.Garden.S01E01.720p.WEB-DL.English.Dub-GRP"),
            false,
        )
        .await;
        assert_eq!(
            rig.library.finalize_upgrade(pair5.new).await.unwrap(),
            FinalizeOutcome::Upgraded
        );
        let records = activity_records(&mut rx);
        let upgraded = records
            .iter()
            .find(|r| r.kind == "media_file.upgraded")
            .unwrap();
        assert_eq!(upgraded.metadata["new_audio_languages"], json!(["en"]));
        assert_eq!(upgraded.metadata["reason"], "language");

        // Guessed title (no audio token, guesses original ja): never rejects;
        // when old already has a preferred (eng under en override), quality decides.
        let pair6 = finalize_pair(
            &rig,
            "720p",
            "4K",
            Some(5),
            true,
            &["eng"],
            &["und"],
            Some("en"),
            Some("Kaiju.Garden.S01E01.WEB-DL.x264-GRP"),
            false,
        )
        .await;
        assert_eq!(
            rig.library.finalize_upgrade(pair6.new).await.unwrap(),
            FinalizeOutcome::Upgraded
        );
        let records = activity_records(&mut rx);
        let upgraded = records
            .iter()
            .find(|r| r.kind == "media_file.upgraded")
            .unwrap();
        assert_eq!(upgraded.metadata["reason"], "quality");

        // Guessed title over a file with none of the preferred languages is a
        // language win (rus under server default ja,en).
        let pair7 = finalize_pair(
            &rig,
            "4K",
            "720p",
            Some(5),
            true,
            &["rus"],
            &["und"],
            None,
            Some("Kaiju.Garden.S01E01.WEB-DL.x264-GRP"),
            false,
        )
        .await;
        assert_eq!(
            rig.library.finalize_upgrade(pair7.new).await.unwrap(),
            FinalizeOutcome::Upgraded
        );
        let records = activity_records(&mut rx);
        let upgraded = records
            .iter()
            .find(|r| r.kind == "media_file.upgraded")
            .unwrap();
        assert_eq!(upgraded.metadata["reason"], "language");

        // Guessed title does not skip the margin over a file with a preferred
        // language: lower quality gets rejected on quality.
        let pair8 = finalize_pair(
            &rig,
            "4K",
            "720p",
            Some(5),
            true,
            &["eng"],
            &["und"],
            None,
            Some("Kaiju.Garden.S01E01.WEB-DL.x264-GRP"),
            false,
        )
        .await;
        assert_eq!(
            rig.library.finalize_upgrade(pair8.new).await.unwrap(),
            FinalizeOutcome::Rejected
        );
        let records = activity_records(&mut rx);
        let rejected = records
            .iter()
            .find(|r| r.kind == "media_file.upgrade_rejected")
            .unwrap();
        assert_eq!(rejected.metadata["reason"], "quality");
    }
}

#[tokio::test]
async fn apply_analysis_enqueues_upgrade_finalize_only_for_superseding_files() {
    for backend in backends() {
        let rig = make_rig(backend).await;
        let profile = rig.profile(true, Some(100), Some(5)).await;
        let (movie, _) = movie_with_file(&rig, profile, "720p", None, "AAC Stereo", true).await;
        let old = Uuid::new_v4();
        insert_file(
            &rig.db,
            old,
            Some(movie),
            None,
            Some("720p"),
            Some("h264"),
            Some("aac"),
            Some(quality_metadata("AAC Stereo")),
            true,
            false,
            false,
            None,
            Some(100),
        )
        .await;
        let new = Uuid::new_v4();
        insert_file(
            &rig.db,
            new,
            Some(movie),
            None,
            Some("1080p"),
            Some("h264"),
            Some("aac"),
            Some(quality_metadata("AAC Stereo")),
            false,
            false,
            false,
            Some(old),
            Some(100),
        )
        .await;
        let result = analysis_result();
        rig.library.apply_analysis(new, Ok(result)).await.unwrap();
        let jobs = job_rows(&rig.db).await;
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].0, "Mydia.Jobs.UpgradeFinalize");
        assert_eq!(jobs[0].1["media_file_id"], new.to_string());

        // Re-analysis (already analyzed) does not enqueue again.
        let result = analysis_result();
        assert_eq!(
            rig.library.apply_analysis(new, Ok(result)).await.unwrap(),
            mydia_library::analysis::ApplyOutcome::AlreadyAnalyzed
        );
        assert_eq!(job_rows(&rig.db).await.len(), 1);

        // A file without a supersedes pointer never enqueues.
        let plain = Uuid::new_v4();
        insert_file(
            &rig.db,
            plain,
            Some(movie),
            None,
            Some("1080p"),
            Some("h264"),
            Some("aac"),
            Some(quality_metadata("AAC Stereo")),
            false,
            false,
            false,
            None,
            Some(100),
        )
        .await;
        let result = analysis_result();
        rig.library.apply_analysis(plain, Ok(result)).await.unwrap();
        assert_eq!(job_rows(&rig.db).await.len(), 1);
        let _ = rig.jobs;
    }
}

#[tokio::test]
async fn stuck_upgrades_counts_files_still_holding_their_old_copy_after_an_hour() {
    for backend in backends() {
        let rig = make_rig(backend).await;
        assert_eq!(rig.library.stuck_upgrades().await.unwrap(), 0);
        let movie = Uuid::new_v4();
        insert_item(
            &rig.db,
            movie,
            "movie",
            "Paper Harbour",
            None,
            true,
            None,
            None,
            None,
            None,
        )
        .await;
        let old = Uuid::new_v4();
        let stuck = Uuid::new_v4();
        let recent = Uuid::new_v4();
        for (id, supersedes) in [(old, None), (stuck, Some(old)), (recent, Some(old))] {
            insert_file(
                &rig.db,
                id,
                Some(movie),
                None,
                Some("1080p"),
                None,
                None,
                None,
                true,
                false,
                false,
                supersedes,
                None,
            )
            .await;
        }
        // Imported half an hour ago: finalize may still run.
        exec(
            &rig.db,
            &format!(
                "UPDATE media_files SET inserted_at = '2026-03-01T11:30:00Z' WHERE id = '{recent}'"
            ),
        )
        .await;
        assert_eq!(
            rig.library.stuck_upgrades().await.unwrap(),
            1,
            "{backend:?}"
        );
    }
}

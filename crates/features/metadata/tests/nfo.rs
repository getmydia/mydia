//! `Mydia.Metadata.NfoWriter` integration: writes `.nfo` sidecars for items
//! whose library path has `write_nfo` on, and writes nothing when it is off.
//! Local directories and `s3://` roots (through the library's in-process
//! `FakeS3` storage backend) are covered.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup or assertion failure must fail the test; one test walks the full writer flow"
)]

use crate::common;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use mydia_config::ConfigHandle;
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_library::Library;
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory, MediaNfoWriter, ScanRecord};
use mydia_library::test_support::FakeS3;
use mydia_metadata::Metadata;
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

#[derive(Clone)]
struct Paths {
    inner: Arc<Mutex<Vec<LibraryPathData>>>,
}

impl Paths {
    fn new(paths: Vec<LibraryPathData>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(paths)),
        }
    }

    fn set_write_nfo(&self, id: Uuid, enabled: bool) {
        let mut paths = self.inner.lock().unwrap();
        if let Some(path) = paths.iter_mut().find(|p| p.id == id.to_string()) {
            path.write_nfo = enabled;
        }
    }
}

#[async_trait]
impl LibraryPathDirectory for Paths {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self.inner.lock().unwrap().clone())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self
            .inner
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.id == id)
            .cloned())
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(self
            .inner
            .lock()
            .unwrap()
            .iter()
            .filter_map(|p| {
                let id = Uuid::parse_str(&p.id).ok()?;
                ids.contains(&id).then(|| (id, p.path.clone()))
            })
            .collect())
    }

    async fn category_paths(&self, _id: &str) -> Result<BTreeMap<String, String>, String> {
        Ok(BTreeMap::new())
    }

    async fn record_scan(&self, _id: Uuid, _record: ScanRecord) -> Result<(), String> {
        Ok(())
    }
}

fn path_data(id: Uuid, path: &str, write_nfo: bool) -> LibraryPathData {
    LibraryPathData {
        id: id.to_string(),
        path: path.to_owned(),
        r#type: "mixed".to_owned(),
        monitored: true,
        scan_interval: None,
        last_scan_at: None,
        auto_organize: false,
        auto_import: false,
        write_nfo,
        auto_rename: false,
        tv_metadata_source: Some("tvdb".to_owned()),
    }
}

fn sql_text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn metadata() -> String {
    serde_json::json!({
        "provider_id": "603",
        "provider": "tmdb",
        "media_type": "movie",
        "title": "The Matrix",
        "original_title": "The Matrix",
        "year": 1999,
        "vote_average": 8.0,
        "overview": "Neo",
        "imdb_id": "tt0133093",
        "genres": ["Action"],
        "cast": [{"name": "Keanu Reeves", "character": "Neo"}],
        "seasons": []
    })
    .to_string()
}

fn show_metadata() -> String {
    serde_json::json!({
        "provider_id": "81189",
        "provider": "tvdb",
        "media_type": "tv_show",
        "title": "Breaking Bad",
        "year": 2008,
        "vote_average": 9.0,
        "seasons": [{"season_number": 1, "name": "Season 1", "overview": "Chemistry"}],
        "cast": []
    })
    .to_string()
}

async fn metadata_service(db: &TestDb) -> Metadata {
    let clock = FixedClock::new(common::now());
    let config: ConfigHandle = common::config(db, None, &[]).await;
    Metadata::new(db.db().clone(), Arc::new(clock), config)
}

async fn write_item(
    metadata: &Metadata,
    paths: &Paths,
    db: &TestDb,
    item_id: Uuid,
) -> Result<(), String> {
    let events = EventBus::new(16);
    let library = Library::new(
        db.db().clone(),
        Arc::new(FixedClock::new(common::now())),
        events,
    )
    .with_library_paths(Arc::new(paths.clone()));
    metadata.maybe_write_nfos(&library, item_id).await
}

#[tokio::test]
async fn local_write_nfo_toggle_controls_movie_and_tv_sidecars() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().display().to_string();
        let lp_id = Uuid::from_u128(0x100);
        let movie_id = Uuid::from_u128(0x101);
        let movie_file_id = Uuid::from_u128(0x102);
        let show_id = Uuid::from_u128(0x103);
        let episode_id = Uuid::from_u128(0x105);
        let episode_file_id = Uuid::from_u128(0x106);
        std::fs::create_dir_all(dir.path().join("The Matrix (1999)")).unwrap();
        std::fs::create_dir_all(dir.path().join("Breaking Bad/Season 01")).unwrap();

        let rows = [
            format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at, \
                     from_env, disabled, write_nfo, tv_metadata_source, default_for_movies, \
                     default_for_series) VALUES ('{lp_id}', {}, 'mixed', '{TS}', '{TS}', \
                     FALSE, FALSE, TRUE, 'tvdb', FALSE, FALSE)",
                sql_text(&root)
            ),
            format!(
                "INSERT INTO media_items (id, type, title, tmdb_id, metadata, inserted_at, updated_at) \
                     VALUES ('{movie_id}', 'movie', 'The Matrix', 603, {}, '{TS}', '{TS}')",
                sql_text(&metadata())
            ),
            format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                     size, metadata, inserted_at, updated_at) VALUES ('{movie_file_id}', \
                     '{movie_id}', '{lp_id}', 'The Matrix (1999)/The Matrix (1999).mkv', 10, \
                     '{{}}', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_items (id, type, title, tmdb_id, tvdb_id, metadata, \
                     inserted_at, updated_at) VALUES ('{show_id}', 'tv_show', 'Breaking Bad', \
                     1396, 81189, {}, '{TS}', '{TS}')",
                sql_text(&show_metadata())
            ),
            format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, \
                     title, air_date, metadata, inserted_at, updated_at) VALUES ('{episode_id}', \
                     '{show_id}', 1, 1, 'Pilot', '2008-01-20', \
                     '{{\"name\":\"Pilot\",\"overview\":\"A teacher cooks\",\"runtime\":58,\"air_date\":\"2008-01-20\"}}', \
                     '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, episode_id, library_path_id, relative_path, \
                     size, metadata, inserted_at, updated_at) VALUES ('{episode_file_id}', \
                     '{episode_id}', '{lp_id}', 'Breaking Bad/Season 01/Breaking Bad S01E01.mkv', \
                     10, '{{}}', '{TS}', '{TS}')"
            ),
        ];
        execute_all(
            db.db(),
            &rows.iter().map(String::as_str).collect::<Vec<_>>(),
        )
        .await;

        let paths = Paths::new(vec![path_data(lp_id, &root, true)]);
        let metadata = metadata_service(&db).await;
        write_item(&metadata, &paths, &db, movie_id).await.unwrap();
        write_item(&metadata, &paths, &db, show_id).await.unwrap();

        let movie_nfo = dir.path().join("The Matrix (1999)/The Matrix (1999).nfo");
        let movie_xml = std::fs::read_to_string(&movie_nfo).unwrap();
        assert!(movie_xml.contains("<movie>\n"));
        assert!(movie_xml.contains("  <title>The Matrix</title>\n"));
        assert!(movie_xml.contains("  <rating>8.0</rating>\n"));
        assert!(movie_xml.contains("  <uniqueid type=\"tmdb\">603</uniqueid>\n"));
        assert!(movie_xml.contains(
            "  <actor>\n    <name>Keanu Reeves</name>\n    <role>Neo</role>\n  </actor>\n"
        ));

        let tvshow_xml =
            std::fs::read_to_string(dir.path().join("Breaking Bad/tvshow.nfo")).unwrap();
        assert!(tvshow_xml.contains("<tvshow>\n"));
        assert!(tvshow_xml.contains("  <title>Breaking Bad</title>\n"));
        assert!(tvshow_xml.contains("  <uniqueid type=\"tvdb\">81189</uniqueid>\n"));
        let season_xml =
            std::fs::read_to_string(dir.path().join("Breaking Bad/Season 01/season.nfo")).unwrap();
        assert!(season_xml.contains("<season>\n"));
        assert!(season_xml.contains("  <title>Season 1</title>\n"));
        assert!(season_xml.contains("  <plot>Chemistry</plot>\n"));
        let episode_xml = std::fs::read_to_string(
            dir.path()
                .join("Breaking Bad/Season 01/Breaking Bad S01E01.nfo"),
        )
        .unwrap();
        assert!(episode_xml.contains("<episodedetails>\n"));
        assert!(episode_xml.contains("  <title>Pilot</title>\n"));
        assert!(episode_xml.contains("  <season>1</season>\n"));
        assert!(episode_xml.contains("  <episode>1</episode>\n"));
        assert!(episode_xml.contains("  <aired>2008-01-20</aired>\n"));
        assert!(episode_xml.contains("  <plot>A teacher cooks</plot>\n"));
        assert!(episode_xml.contains("  <runtime>58</runtime>\n"));

        // Turning the library path's toggle off writes nothing and leaves an
        // existing file alone (Elixir filters `library_path.write_nfo`).
        paths.set_write_nfo(lp_id, false);
        std::fs::remove_file(&movie_nfo).unwrap();
        std::fs::remove_file(dir.path().join("Breaking Bad/tvshow.nfo")).unwrap();
        std::fs::remove_file(dir.path().join("Breaking Bad/Season 01/season.nfo")).unwrap();
        std::fs::remove_file(
            dir.path()
                .join("Breaking Bad/Season 01/Breaking Bad S01E01.nfo"),
        )
        .unwrap();
        write_item(&metadata, &paths, &db, movie_id).await.unwrap();
        write_item(&metadata, &paths, &db, show_id).await.unwrap();
        assert!(!movie_nfo.exists());
        assert!(!dir.path().join("Breaking Bad/tvshow.nfo").exists());
        assert!(
            !dir.path()
                .join("Breaking Bad/Season 01/season.nfo")
                .exists()
        );
        assert!(
            !dir.path()
                .join("Breaking Bad/Season 01/Breaking Bad S01E01.nfo")
                .exists()
        );
    }
}

#[tokio::test]
async fn s3_write_nfo_puts_objects_through_storage() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let fake = FakeS3::start("library").await;
        let lp_id = Uuid::from_u128(0x200);
        let show_id = Uuid::from_u128(0x201);
        let episode_id = Uuid::from_u128(0x202);
        let file_id = Uuid::from_u128(0x203);
        let backend_id = Uuid::from_u128(0x204);
        let rows = [
            format!(
                "INSERT INTO storage_backends (id, name, endpoint, region, bucket, \
                     access_key_id, secret_access_key, path_style, inserted_at, updated_at) \
                     VALUES ('{backend_id}', 'media', {}, 'us-east-1', {}, 'AKIDEXAMPLE', \
                     'secret', TRUE, '{TS}', '{TS}')",
                sql_text(fake.endpoint()),
                sql_text(fake.bucket())
            ),
            format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at, \
                     from_env, disabled, write_nfo, tv_metadata_source, default_for_movies, \
                     default_for_series) VALUES ('{lp_id}', 's3://media/tv', 'mixed', \
                     '{TS}', '{TS}', FALSE, FALSE, TRUE, 'tvdb', FALSE, FALSE)"
            ),
            format!(
                "INSERT INTO media_items (id, type, title, tmdb_id, tvdb_id, metadata, \
                     inserted_at, updated_at) VALUES ('{show_id}', 'tv_show', 'Breaking Bad', \
                     1396, 81189, {}, '{TS}', '{TS}')",
                sql_text(&show_metadata())
            ),
            format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, \
                     title, air_date, metadata, inserted_at, updated_at) VALUES ('{episode_id}', \
                     '{show_id}', 1, 2, 'Cat''s in the Bag...', '2008-01-27', \
                     '{{\"air_date\":\"2008-01-27\"}}', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, episode_id, library_path_id, relative_path, \
                     size, metadata, inserted_at, updated_at) VALUES ('{file_id}', \
                     '{episode_id}', '{lp_id}', 'Breaking Bad/Season 01/Breaking Bad S01E02.mkv', \
                     10, '{{}}', '{TS}', '{TS}')"
            ),
        ];
        execute_all(
            db.db(),
            &rows.iter().map(String::as_str).collect::<Vec<_>>(),
        )
        .await;

        let paths = Paths::new(vec![path_data(lp_id, "s3://media/tv", true)]);
        let metadata = metadata_service(&db).await;
        write_item(&metadata, &paths, &db, show_id).await.unwrap();

        let tvshow = fake.get("tv/Breaking Bad/tvshow.nfo").expect("tvshow.nfo");
        assert!(String::from_utf8_lossy(&tvshow).contains("<tvshow>\n"));
        let season = fake
            .get("tv/Breaking Bad/Season 01/season.nfo")
            .expect("season.nfo");
        assert!(String::from_utf8_lossy(&season).contains("<season>\n"));
        let episode = fake
            .get("tv/Breaking Bad/Season 01/Breaking Bad S01E02.nfo")
            .expect("episode nfo");
        let episode_xml = String::from_utf8_lossy(&episode);
        assert!(episode_xml.contains("  <title>Cat&apos;s in the Bag...</title>\n"));
        assert!(episode_xml.contains("  <aired>2008-01-27</aired>\n"));
    }
}

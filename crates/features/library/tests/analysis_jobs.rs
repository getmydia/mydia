//! File analysis on both backends: the `FileAnalysis`, `HdrBackfill` and
//! `ExtraClassification` workers run through a manual job engine over
//! synthesized media, plus `apply_analysis`'s guards and the on-play
//! `ensure_codec_info` fallback.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{TimeZone as _, Utc};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_http::Feature as _;
use mydia_jobs::{Engine, JobState, Jobs, Worker};
use mydia_library::analysis::{
    AnalysisError, ApplyOutcome, EXTRA_CLASSIFICATION, ExtraClassification, FILE_ANALYSIS,
    FileAnalysis, FileAnalysisResult, HDR_BACKFILL, HdrBackfill,
};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_library::test_support::FakeS3;
use mydia_library::{FileRef, Library, LibraryFeature};
use mydia_media::synth::{self, Synth};
use sea_orm::{ConnectionTrait as _, Statement};
use serde_json::{Value, json};
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 1, 12, 0, 0).unwrap()
}

struct Roots(HashMap<Uuid, String>);

#[async_trait]
impl LibraryPathDirectory for Roots {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self
            .0
            .iter()
            .map(|(id, path)| LibraryPathData {
                id: id.to_string(),
                path: path.clone(),
                r#type: "mixed".to_owned(),
                monitored: true,
                scan_interval: None,
                last_scan_at: None,
                auto_organize: false,
                auto_import: false,
                write_nfo: false,
                auto_rename: false,
                tv_metadata_source: None,
            })
            .collect())
    }

    async fn get(&self, _id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(None)
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter_map(|id| self.0.get(id).map(|p| (*id, p.clone())))
            .collect())
    }
}

struct Env {
    _db: TestDb,
    db: Db,
    clock: Arc<FixedClock>,
    lib: Library,
    jobs: Arc<Jobs>,
    root: tempfile::TempDir,
    lib_id: Uuid,
    s3_id: Uuid,
    fake: FakeS3,
    /// Parent of every file row that names none (`media_files_has_parent`).
    item: Uuid,
}

async fn env(backend: mydia_db::Backend) -> Env {
    let test_db = TestDb::migrated(backend).await;
    let db = test_db.db().clone();
    let clock = Arc::new(FixedClock::new(now()));
    let root = tempfile::tempdir().unwrap();
    let lib_id = Uuid::new_v4();
    let s3_id = Uuid::new_v4();
    let item = Uuid::new_v4();
    let root_path = root.path().display().to_string();
    execute_all(
        &db,
        &[
            &format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{lib_id}', '{root_path}', 'mixed', '{TS}', '{TS}')"
            ),
            &format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{s3_id}', 's3://wasabi/media', 'mixed', '{TS}', '{TS}')"
            ),
            &format!(
                "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
                 VALUES ('{item}', 'movie', 'Parent', '{TS}', '{TS}')"
            ),
        ],
    )
    .await;
    let roots = Roots(HashMap::from([
        (lib_id, root_path),
        (s3_id, "s3://wasabi/media".to_owned()),
    ]));
    let fake = FakeS3::start("media").await;
    let lib = Library::new(db.clone(), clock.clone(), mydia_events::EventBus::new(16))
        .with_library_paths(Arc::new(roots))
        .with_storage_backends(vec![fake.backend("wasabi")]);
    let jobs = Arc::new(Jobs::new(db.clone(), clock.clone()));
    Env {
        _db: test_db,
        db,
        clock,
        lib,
        jobs,
        root,
        lib_id,
        s3_id,
        fake,
        item,
    }
}

impl Env {
    /// Stores a local synthesized file under the fake S3 media prefix.
    fn put_s3(&self, key: &str, local: &str) {
        let bytes = std::fs::read(self.root.path().join(local)).unwrap();
        self.fake.put(key, bytes);
    }

    fn engine(&self, workers: Vec<Arc<dyn Worker>>) -> Engine {
        Engine::builder((*self.jobs).clone())
            .workers(workers)
            .node("test-node")
            .manual()
            .build()
            .unwrap()
    }

    fn synth(&self, rel: &str, synth: &Synth<'_>) {
        let path = self.root.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let stem = Path::new(rel).file_stem().unwrap().to_str().unwrap();
        synth::video(path.parent().unwrap(), stem, synth);
    }

    async fn exec(&self, sql: &str) {
        execute_all(&self.db, &[sql]).await;
    }

    /// A file row (Elixir encodings); `extra` is raw `column = value` SQL.
    async fn file(&self, lib: Option<Uuid>, rel: &str, cols: &[(&str, &str)]) -> Uuid {
        let id = Uuid::new_v4();
        let mut names = vec![
            "id",
            "library_path_id",
            "relative_path",
            "inserted_at",
            "updated_at",
        ];
        let lib = lib.map_or("NULL".to_owned(), |l| format!("'{l}'"));
        let mut values = vec![
            format!("'{id}'"),
            lib,
            format!("'{rel}'"),
            format!("'{TS}'"),
            format!("'{TS}'"),
        ];
        for (n, v) in cols {
            names.push(n);
            values.push((*v).to_owned());
        }
        if !cols
            .iter()
            .any(|(n, _)| *n == "media_item_id" || *n == "episode_id")
        {
            names.push("media_item_id");
            values.push(format!("'{}'", self.item));
        }
        self.exec(&format!(
            "INSERT INTO media_files ({}) VALUES ({})",
            names.join(", "),
            values.join(", ")
        ))
        .await;
        id
    }

    async fn file_owned(&self, cols: Vec<(&'static str, String)>) -> Uuid {
        let refs: Vec<(&str, &str)> = cols.iter().map(|(n, v)| (*n, v.as_str())).collect();
        let rel = format!("{}.mkv", Uuid::new_v4());
        self.file(Some(self.lib_id), &rel, &refs).await
    }

    async fn row(&self, id: Uuid) -> HashMap<String, Value> {
        let backend = self.db.conn().get_database_backend();
        let sql = format!(
            "SELECT codec, audio_codec, resolution, bitrate, hdr_format, dolby_vision_profile, \
             metadata, CAST(analyzed_at AS TEXT) AS analyzed_at, analysis_attempts, \
             last_analysis_error, size, CAST(hdr_backfilled_at AS TEXT) AS hdr_backfilled_at, \
             extra_kind, extra_source, CAST(extra_checked_at AS TEXT) AS extra_checked_at \
             FROM media_files WHERE id = '{id}'"
        );
        let row = self
            .db
            .conn()
            .query_one_raw(Statement::from_string(backend, sql))
            .await
            .unwrap()
            .unwrap();
        let mut out = HashMap::new();
        for col in [
            "codec",
            "audio_codec",
            "resolution",
            "hdr_format",
            "metadata",
            "analyzed_at",
            "last_analysis_error",
            "hdr_backfilled_at",
            "extra_kind",
            "extra_source",
            "extra_checked_at",
        ] {
            let v: Option<String> = row.try_get("", col).unwrap();
            out.insert(col.to_owned(), v.map_or(Value::Null, Value::from));
        }
        for col in ["bitrate", "dolby_vision_profile", "analysis_attempts"] {
            let v: Option<i32> = row.try_get("", col).unwrap();
            out.insert(col.to_owned(), v.map_or(Value::Null, Value::from));
        }
        let size: Option<i64> = row.try_get("", "size").unwrap();
        out.insert("size".to_owned(), size.map_or(Value::Null, Value::from));
        out
    }

    async fn job_states(&self, worker: &str) -> Vec<String> {
        let backend = self.db.conn().get_database_backend();
        let rows = self
            .db
            .conn()
            .query_all_raw(Statement::from_string(
                backend,
                format!(
                    "SELECT CAST(state AS TEXT) AS state FROM oban_jobs WHERE worker = '{worker}' ORDER BY id"
                ),
            ))
            .await
            .unwrap();
        rows.iter()
            .map(|r| r.try_get::<String>("", "state").unwrap())
            .collect()
    }
}

fn metadata(row: &HashMap<String, Value>) -> Value {
    serde_json::from_str(row["metadata"].as_str().unwrap()).unwrap()
}

fn analyzed_at_is_now(row: &HashMap<String, Value>) -> bool {
    let text = row["analyzed_at"].as_str().unwrap_or_default();
    text.starts_with("2026-09-01T12:00:00") || text.starts_with("2026-09-01 12:00:00")
}

#[tokio::test]
async fn file_analysis_worker_fills_tech_metadata_from_ffprobe() {
    let Some(_tools) = synth::require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let e = env(backend).await;
        e.synth("Movie/movie.mkv", &Synth::default());
        e.put_s3("media/r.mkv", "Movie/movie.mkv");
        let ok = e
            .file(
                Some(e.lib_id),
                "Movie/movie.mkv",
                &[(
                    "metadata",
                    r#"'{"trashed_missing": false, "source": null}'"#,
                )],
            )
            .await;
        let missing = e.file(Some(e.lib_id), "Gone/gone.mkv", &[]).await;
        let unresolved = e.file(None, "x.mkv", &[]).await;
        let remote = e.file(Some(e.s3_id), "r.mkv", &[]).await;
        let spent = e
            .file(
                Some(e.lib_id),
                "Movie/movie.mkv.old",
                &[("analysis_attempts", "3")],
            )
            .await;

        let engine = e.engine(vec![Arc::new(FileAnalysis::new(e.lib.clone()))]);
        // Cron and the unique options: a second insert in the minute conflicts.
        let first = e
            .jobs
            .insert(FILE_ANALYSIS.new_job(json!({})))
            .await
            .unwrap();
        let second = e
            .jobs
            .insert(FILE_ANALYSIS.new_job(json!({})))
            .await
            .unwrap();
        assert!(!first.conflict && second.conflict, "{backend:?}");
        let ran = engine.drain("analysis").await.unwrap();
        assert_eq!(
            ran,
            vec![(first.job.id, JobState::Completed)],
            "{backend:?}"
        );

        let row = e.row(ok).await;
        assert_eq!(row["codec"], json!("h264"), "{backend:?}");
        assert_eq!(row["audio_codec"], json!("aac"));
        assert_eq!(row["resolution"], json!("720p"));
        assert_eq!(row["hdr_format"], Value::Null);
        assert_eq!(row["analysis_attempts"], json!(0));
        assert_eq!(row["last_analysis_error"], Value::Null);
        assert!(analyzed_at_is_now(&row), "{row:?}");
        let size = std::fs::metadata(e.root.path().join("Movie/movie.mkv"))
            .unwrap()
            .len();
        assert_eq!(row["size"], json!(size));
        let meta = metadata(&row);
        assert_eq!(meta["container"], json!("mkv"));
        assert_eq!(
            (meta["width"].clone(), meta["height"].clone()),
            (json!(1280), json!(720))
        );
        assert!(
            (meta["duration"].as_f64().unwrap() - 2.0).abs() < 0.2,
            "{meta}"
        );
        assert_eq!(meta["audio_codec_raw"], json!("AAC Mono"));
        assert_eq!(meta["trashed_missing"], json!(false));
        assert!(meta.get("source").is_none(), "known nulls dropped: {meta}");
        let streams = meta["streams"].as_array().unwrap();
        assert_eq!(streams.len(), 2);
        assert_eq!(streams[0]["type"], json!("video"));
        assert_eq!(streams[0]["codec"], json!("h264"));
        assert_eq!(streams[1]["type"], json!("audio"));
        assert_eq!(streams[1]["channels"], json!(1));

        let row = e.row(missing).await;
        assert_eq!(row["analysis_attempts"], json!(1));
        assert_eq!(row["last_analysis_error"], json!(":file_not_found"));
        assert_eq!(row["analyzed_at"], Value::Null);
        let row = e.row(unresolved).await;
        assert_eq!(row["last_analysis_error"], json!(":path_not_resolved"));
        // S3 files are probed through a presigned URL; spent rows are not
        // retried.
        assert!(analyzed_at_is_now(&e.row(remote).await));
        assert_eq!(e.row(remote).await["analysis_attempts"], json!(0));
        assert_eq!(e.row(spent).await["last_analysis_error"], Value::Null);

        // The repair lane: an analyzed row missing streams is re-probed.
        let movie = e.root.path().join("Movie/movie.mkv");
        std::fs::copy(&movie, e.root.path().join("Movie/copy.mkv")).unwrap();
        let repair = e
            .file(
                Some(e.lib_id),
                "Movie/copy.mkv",
                &[
                    ("analyzed_at", &format!("'{TS}'")),
                    ("codec", "'h264'"),
                    ("resolution", "'720p'"),
                    ("metadata", r#"'{"duration": 2.0, "custom": 1}'"#),
                ],
            )
            .await;
        e.clock.advance(chrono::TimeDelta::minutes(5));
        let report = e
            .lib
            .run_file_analysis(synth::require_ffmpeg().as_ref(), 50, 3)
            .await
            .unwrap();
        let mut analyzed = report.analyzed.clone();
        analyzed.sort_unstable();
        let mut expected = vec![missing, unresolved];
        expected.sort_unstable();
        assert_eq!(analyzed, expected, "{backend:?}");
        assert_eq!(report.repaired, vec![repair], "{backend:?}");
        let meta = metadata(&e.row(repair).await);
        assert_eq!(meta["custom"], json!(1));
        assert_eq!(meta["width"], json!(1280));
        assert!(
            meta.get("audio_codec_raw").is_none(),
            "repair keeps audio_codec_raw out"
        );
        assert_eq!(meta["streams"].as_array().unwrap().len(), 2);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn analyzer_decodes_non_utf8_tag_values_as_latin1() {
    use std::os::unix::fs::PermissionsExt as _;

    use mydia_library::analysis::analyzer;
    use mydia_media::Tools;

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("movie.mkv");
    std::fs::write(&file, b"x").unwrap();
    let script = dir.path().join("ffprobe");
    std::fs::write(
        &script,
        "#!/bin/sh\nprintf '%b' '{\"streams\":[{\"index\":0,\"codec_type\":\"video\",\
         \"codec_name\":\"hevc\",\"width\":1920,\"height\":1080,\
         \"tags\":{\"title\":\"caf\\351\",\"language\":\"jpn\"}},\
         {\"index\":1,\"codec_type\":\"audio\",\"codec_name\":\"aac\",\"channels\":2,\
         \"tags\":{\"title\":\"日本語\"}}],\
         \"format\":{\"format_name\":\"matroska\",\"tags\":{\"title\":\"Caf\\351\"}}}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let tools = Tools::new(script.clone(), script);
    let result = analyzer::analyze(Some(&tools), &file).await.unwrap();
    assert_eq!(result.container.as_deref(), Some("mkv"));
    assert_eq!(result.streams.len(), 2);
    assert_eq!(result.streams[0]["title"], json!("café"));
    assert_eq!(result.streams[0]["language"], json!("jpn"));
    assert_eq!(result.streams[1]["title"], json!("日本語"));
}

#[tokio::test]
async fn file_analysis_records_hdr10_as_the_stored_base() {
    let Some(_tools) = synth::require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let e = env(backend).await;
        e.synth(
            "Hdr/hdr.mkv",
            &Synth {
                video: "libx265",
                hdr10: true,
                audio: Some("ac3"),
                ..Synth::default()
            },
        );
        let id = e.file(Some(e.lib_id), "Hdr/hdr.mkv", &[]).await;
        e.lib
            .run_file_analysis(synth::require_ffmpeg().as_ref(), 50, 3)
            .await
            .unwrap();
        let row = e.row(id).await;
        assert_eq!(row["hdr_format"], json!("hdr10"), "{backend:?} {row:?}");
        assert_eq!(row["codec"], json!("hevc"));
        assert_eq!(row["audio_codec"], json!("ac3"));
        assert_eq!(metadata(&row)["audio_codec_raw"], json!("AC3 Mono"));
        assert_eq!(
            metadata(&row)["streams"][0]["color_transfer"],
            json!("smpte2084")
        );
    }
}

#[tokio::test]
async fn apply_analysis_writes_once_and_never_charges_an_analyzed_row() {
    for backend in backends() {
        let e = env(backend).await;
        let id = e.file(Some(e.lib_id), "a.mkv", &[("size", "10")]).await;
        let result = FileAnalysisResult {
            codec: Some("HEVC (Main 10)".into()),
            audio_codec: Some("DD+ 5.1".into()),
            resolution: Some("4K".into()),
            bitrate: Some(20_000_000),
            ..FileAnalysisResult::default()
        };
        assert_eq!(
            e.lib.apply_analysis(id, Ok(result.clone())).await.unwrap(),
            ApplyOutcome::Applied,
            "{backend:?}"
        );
        let row = e.row(id).await;
        assert_eq!(
            (
                row["codec"].clone(),
                row["audio_codec"].clone(),
                row["size"].clone()
            ),
            (json!("hevc"), json!("eac3"), json!(10)),
            "size is kept when unknown"
        );
        assert_eq!(row["bitrate"], json!(20_000_000));
        assert_eq!(metadata(&row)["audio_codec_raw"], json!("DD+ 5.1"));
        assert_eq!(
            e.lib.apply_analysis(id, Ok(result)).await.unwrap(),
            ApplyOutcome::AlreadyAnalyzed
        );
        assert_eq!(
            e.lib
                .apply_analysis(id, Err(AnalysisError::FfprobeFailed))
                .await
                .unwrap(),
            ApplyOutcome::Failed(AnalysisError::FfprobeFailed)
        );
        assert_eq!(e.row(id).await["analysis_attempts"], json!(0));
        // A missing row is already analyzed, as Elixir's nil `current`.
        assert_eq!(
            e.lib
                .apply_analysis(Uuid::new_v4(), Ok(FileAnalysisResult::default()))
                .await
                .unwrap(),
            ApplyOutcome::AlreadyAnalyzed
        );
        // Reset makes it eligible again.
        assert!(e.lib.reset_analysis_state(id).await.unwrap());
        let row = e.row(id).await;
        assert_eq!(row["analyzed_at"], Value::Null);
        e.lib
            .apply_analysis(id, Err(AnalysisError::FfprobeTimeout))
            .await
            .unwrap();
        let row = e.row(id).await;
        assert_eq!(row["analysis_attempts"], json!(1));
        assert_eq!(row["last_analysis_error"], json!(":ffprobe_timeout"));
    }
}

#[tokio::test]
async fn hdr_backfill_reprobes_legacy_rows_stamps_them_and_reschedules() {
    let Some(_tools) = synth::require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let e = env(backend).await;
        e.synth("Sdr/sdr.mkv", &Synth::default());
        e.put_s3("media/r.mkv", "Sdr/sdr.mkv");
        let legacy = e
            .file(
                Some(e.lib_id),
                "Sdr/sdr.mkv",
                &[
                    ("hdr_format", "'hdr10'"),
                    ("analyzed_at", &format!("'{TS}'")),
                ],
            )
            .await;
        let gone = e
            .file(Some(e.lib_id), "Gone/x.mkv", &[("hdr_format", "'hlg'")])
            .await;
        let remote = e
            .file(Some(e.s3_id), "r.mkv", &[("hdr_format", "'hdr10'")])
            .await;
        let trashed = e
            .file(
                Some(e.lib_id),
                "t.mkv",
                &[
                    ("hdr_format", "'hdr10'"),
                    ("trashed_at", &format!("'{TS}'")),
                ],
            )
            .await;

        let engine = e.engine(vec![Arc::new(HdrBackfill::new(
            e.lib.clone(),
            Some(e.jobs.clone()),
        ))]);
        let job = e
            .jobs
            .insert(HDR_BACKFILL.new_job(json!({})))
            .await
            .unwrap();
        assert!(
            e.jobs
                .insert(HDR_BACKFILL.new_job(json!({})))
                .await
                .unwrap()
                .conflict,
            "{backend:?}"
        );
        let ran = engine.run_once("analysis").await.unwrap();
        assert_eq!(ran, vec![(job.job.id, JobState::Completed)], "{backend:?}");

        let row = e.row(legacy).await;
        assert_eq!(
            row["hdr_format"],
            Value::Null,
            "an SDR file loses the legacy value"
        );
        assert!(row["hdr_backfilled_at"].is_string());
        assert_eq!(row["codec"], Value::Null, "nothing but the HDR columns");
        let row = e.row(gone).await;
        assert_eq!(
            row["hdr_format"],
            json!("hlg"),
            "a missing file is stamped as is"
        );
        assert!(row["hdr_backfilled_at"].is_string());
        assert!(e.row(remote).await["hdr_backfilled_at"].is_string());
        assert_eq!(e.row(remote).await["hdr_format"], Value::Null);
        assert_eq!(e.row(trashed).await["hdr_backfilled_at"], Value::Null);
        // The batch stamped rows, so a follow-up is scheduled 5 s later.
        assert_eq!(
            e.job_states("Mydia.Jobs.HdrBackfill").await,
            vec!["completed".to_owned(), "scheduled".to_owned()]
        );
        // Every row was stamped: the next pass has nothing pending.
        let report = e.lib.run_hdr_backfill(None, 50).await.unwrap();
        assert!(report.stamped.is_empty() && report.skipped.is_empty());
    }
}

#[tokio::test]
async fn extra_classification_demotes_short_movie_files() {
    for backend in backends() {
        let e = env(backend).await;
        let movie = Uuid::new_v4();
        let show = Uuid::new_v4();
        e.exec(&format!(
            "INSERT INTO media_items (id, type, title, metadata, inserted_at, updated_at) \
             VALUES ('{movie}', 'movie', 'M', '{{\"runtime\": 120}}', '{TS}', '{TS}'), \
             ('{show}', 'tv_show', 'S', NULL, '{TS}', '{TS}')"
        ))
        .await;
        let analyzed = format!("'{TS}'");
        let with = |item: Uuid, duration: f64| {
            vec![
                ("media_item_id", format!("'{item}'")),
                ("analyzed_at", analyzed.clone()),
                ("metadata", format!("'{{\"duration\": {duration}}}'")),
            ]
        };
        let feature = e.file_owned(with(movie, 7100.0)).await;
        let bonus = e.file_owned(with(movie, 300.0)).await;
        let mut operator = with(movie, 200.0);
        operator.push(("extra_source", "'operator'".to_owned()));
        let operator = e.file_owned(operator).await;
        let mut was_extra = with(movie, 7200.0);
        was_extra.push(("extra_kind", "'other'".to_owned()));
        was_extra.push(("extra_source", "'duration'".to_owned()));
        let was_extra = e.file_owned(was_extra).await;
        let tv = e.file_owned(with(show, 30.0)).await;

        let engine = e.engine(vec![Arc::new(ExtraClassification::new(e.lib.clone()))]);
        let job = e
            .jobs
            .insert(EXTRA_CLASSIFICATION.new_job(json!({})))
            .await
            .unwrap();
        assert_eq!(
            engine.drain("default").await.unwrap(),
            vec![(job.job.id, JobState::Completed)],
            "{backend:?}"
        );
        let kind =
            |r: &HashMap<String, Value>| (r["extra_kind"].clone(), r["extra_source"].clone());
        let row = e.row(feature).await;
        assert_eq!(kind(&row), (Value::Null, Value::Null), "{backend:?}");
        assert!(row["extra_checked_at"].is_string());
        assert_eq!(
            kind(&e.row(bonus).await),
            (json!("other"), json!("duration"))
        );
        assert_eq!(kind(&e.row(was_extra).await), (Value::Null, Value::Null));
        let row = e.row(operator).await;
        assert_eq!(kind(&row), (Value::Null, json!("operator")));
        assert_eq!(row["extra_checked_at"], Value::Null);
        assert_eq!(e.row(tv).await["extra_checked_at"], Value::Null);

        // Settled movies are re-checked only after 24 hours.
        assert!(e.lib.run_extra_classification(50).await.unwrap().is_empty());
        e.clock.advance(chrono::TimeDelta::hours(25));
        assert_eq!(
            e.lib.run_extra_classification(50).await.unwrap(),
            vec![movie]
        );
    }
}

#[tokio::test]
async fn ensure_codec_info_analyzes_a_never_analyzed_file_on_play() {
    let Some(_tools) = synth::require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let e = env(backend).await;
        e.synth("P/p.mkv", &Synth::default());
        let movie = Uuid::new_v4();
        e.exec(&format!(
            "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
             VALUES ('{movie}', 'movie', 'M', '{TS}', '{TS}')"
        ))
        .await;
        let id = e
            .file(
                Some(e.lib_id),
                "P/p.mkv",
                &[("media_item_id", &format!("'{movie}'"))],
            )
            .await;
        let p = mydia_core::auth::Principal::new(
            Uuid::new_v4(),
            mydia_core::auth::Role::Admin,
            mydia_core::auth::Restrictions::default(),
            None,
            mydia_core::auth::AuthMethod::Session,
        );
        let file = e.lib.playable_file(&p, FileRef::File(id)).await.unwrap();
        assert_eq!(file.video_codec, None);
        let file = e.lib.ensure_codec_info(file).await;
        assert_eq!(file.video_codec.as_deref(), Some("h264"), "{backend:?}");
        assert_eq!(file.container.as_deref(), Some("mkv"));
        assert!(file.duration.is_some());

        // Analyzed without a duration: the duration is probed and stored.
        std::fs::copy(e.root.path().join("P/p.mkv"), e.root.path().join("P/q.mkv")).unwrap();
        let other = e
            .file(
                Some(e.lib_id),
                "P/q.mkv",
                &[
                    ("media_item_id", &format!("'{movie}'")),
                    ("analyzed_at", &format!("'{TS}'")),
                    ("metadata", r#"'{"custom": true}'"#),
                ],
            )
            .await;
        let file = e.lib.playable_file(&p, FileRef::File(other)).await.unwrap();
        let file = e.lib.ensure_codec_info(file).await;
        assert!(file.duration.is_some_and(|d| (d - 2.0).abs() < 0.2));
        let meta = metadata(&e.row(other).await);
        assert_eq!(meta["custom"], json!(true));
        assert!(meta["duration"].is_number());
    }
}

#[tokio::test]
async fn ensure_codec_info_does_not_charge_an_attempt_for_a_missing_file() {
    for backend in backends() {
        let e = env(backend).await;
        let movie = Uuid::new_v4();
        e.exec(&format!(
            "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
             VALUES ('{movie}', 'movie', 'M', '{TS}', '{TS}')"
        ))
        .await;
        let id = e
            .file(
                Some(e.lib_id),
                "P/gone.mkv",
                &[("media_item_id", &format!("'{movie}'"))],
            )
            .await;
        let p = mydia_core::auth::Principal::new(
            Uuid::new_v4(),
            mydia_core::auth::Role::Admin,
            mydia_core::auth::Restrictions::default(),
            None,
            mydia_core::auth::AuthMethod::Session,
        );
        let file = e.lib.playable_file(&p, FileRef::File(id)).await.unwrap();
        for _ in 0..3 {
            let file = e.lib.ensure_codec_info(file.clone()).await;
            assert_eq!(file.video_codec, None, "{backend:?}");
        }
        let row = e.row(id).await;
        assert_eq!(row["analysis_attempts"], json!(0), "{backend:?}");
        assert_eq!(row["last_analysis_error"], Value::Null, "{backend:?}");
        assert!(!e.lib.is_analyzed(id).await);
    }
}

#[test]
fn the_feature_registers_analysis_workers_and_cron() {
    let cron = LibraryFeature.cron();
    let find = |name: &str| {
        cron.iter()
            .find(|c| c.worker.name == name)
            .map(|c| c.expr.as_str())
    };
    assert_eq!(find("Mydia.Jobs.FileAnalysis"), Some("* * * * *"));
    assert_eq!(find("Mydia.Jobs.ExtraClassification"), Some("*/5 * * * *"));
    assert_eq!(
        (FILE_ANALYSIS.queue, FILE_ANALYSIS.max_attempts),
        ("analysis", 3)
    );
    assert_eq!(
        (HDR_BACKFILL.queue, HDR_BACKFILL.max_attempts),
        ("analysis", 3)
    );
    assert_eq!(
        (
            EXTRA_CLASSIFICATION.queue,
            EXTRA_CLASSIFICATION.max_attempts
        ),
        ("default", 3)
    );
}

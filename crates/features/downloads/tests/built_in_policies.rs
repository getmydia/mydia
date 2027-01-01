//! What Mydia does with the built-in client's torrents: the space guard, the
//! automatic file selection, the seeding target, early imports and the
//! operator's file choice. Ports Elixir's `SpaceGuardTest`,
//! `FileSelectionPolicyTest`, `SeedingPolicyTest`, `EarlyImportTest` and
//! `TorrentFilesTest` against a fake rqbit API.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::{BTreeSet, HashMap};
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex};

use crate::common::{Ctx, ctx, ctx_with_env, job_rows, make_job, spawn_router, upgraded_at};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Duration, Utc};
use mydia_core::clock::Clock as _;
use mydia_db::harness::backends;
use mydia_db::types::UtcSeconds;
use mydia_downloads::Downloads;
use mydia_downloads::built_in::Runtime;
use mydia_downloads::built_in::config::{
    BuiltInConfig, OtherClients, Section, SeedGoalAction, SystemProbe,
};
use mydia_downloads::built_in::engine::Credentials;
use mydia_downloads::built_in::file_selection_policy::SelectionOutcome;
use mydia_downloads::built_in::seeding_policy::SeedingOutcome;
use mydia_downloads::built_in::space_guard::{Ports, SpaceGuard, write_record_file};
use mydia_downloads::built_in::status::{DiskState, EngineState, Status, StatusCell};
use mydia_downloads::client_removal::RemovalResult;
use mydia_downloads::history::NewDownload;
use mydia_downloads::jobs::DownloadMonitor;
use mydia_downloads::model::{DownloadView, FileProgress};
use mydia_downloads::torrent_files::TorrentFilesError;
use mydia_events::EventBus;
use mydia_jobs::{Outcome, Worker as _};
use mydia_system::hooks::BuiltInHealthSource;
use sea_orm::Set;
use serde_json::{Value, json};
use uuid::Uuid;

// ── The space guard ────────────────────────────────────────────────────────

const GIB: u64 = 1024 * 1024 * 1024;
const RESERVE: u64 = 5_000_000_000;

#[derive(Default)]
struct Volume {
    free: Option<u64>,
    reserve: u64,
    /// `None` makes listing fail.
    torrents: Option<Vec<(String, bool)>>,
    calls: Vec<String>,
    fail_writes: bool,
}

#[derive(Clone)]
struct FakePorts(Arc<Mutex<Volume>>);

#[async_trait::async_trait]
impl Ports for FakePorts {
    fn reserve(&self) -> u64 {
        self.0.lock().unwrap().reserve
    }

    async fn free_bytes(&self, path: &str) -> Result<u64, String> {
        let mut volume = self.0.lock().unwrap();
        volume.calls.push(format!("free {path}"));
        volume.free.ok_or_else(|| "df unavailable".to_owned())
    }

    async fn list(&self) -> Result<Vec<(String, bool)>, String> {
        let volume = self.0.lock().unwrap();
        volume.torrents.clone().ok_or_else(|| "refused".to_owned())
    }

    async fn pause(&self, id: &str) -> Result<(), String> {
        self.act("pause", id, false);
        Ok(())
    }

    async fn resume(&self, id: &str) -> Result<(), String> {
        self.act("resume", id, true);
        Ok(())
    }

    async fn write_record(&self, path: &FsPath, ids: &BTreeSet<String>) -> std::io::Result<()> {
        if self.0.lock().unwrap().fail_writes {
            return Err(std::io::Error::other("eacces"));
        }
        write_record_file(path, ids).await
    }
}

impl FakePorts {
    fn act(&self, what: &str, id: &str, downloading: bool) {
        let mut volume = self.0.lock().unwrap();
        volume.calls.push(format!("{what} {id}"));
        for torrent in volume.torrents.iter_mut().flatten() {
            if torrent.0 == id {
                torrent.1 = downloading;
            }
        }
    }
}

struct Guarded {
    dir: tempfile::TempDir,
    volume: Arc<Mutex<Volume>>,
    status: StatusCell,
    guard: SpaceGuard<FakePorts>,
}

impl Guarded {
    async fn new(record: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        if let Some(record) = record {
            std::fs::write(dir.path().join("space-paused"), record).unwrap();
        }
        let volume = Arc::new(Mutex::new(Volume {
            free: Some(100 * GIB),
            reserve: RESERVE,
            torrents: Some(Vec::new()),
            ..Volume::default()
        }));
        let status = StatusCell::new(EventBus::new(16));
        status.set(Some(Status {
            engine: EngineState::Running,
            ..Status::default()
        }));
        let guard = SpaceGuard::new(
            FakePorts(Arc::clone(&volume)),
            status.clone(),
            "/downloads",
            &dir.path().to_string_lossy(),
        )
        .await;
        Self {
            dir,
            volume,
            status,
            guard,
        }
    }

    fn torrents(&self, torrents: &[(&str, bool)]) {
        self.volume.lock().unwrap().torrents = Some(
            torrents
                .iter()
                .map(|(id, downloading)| ((*id).to_owned(), *downloading))
                .collect(),
        );
    }

    fn free(&self, free: Option<u64>) {
        self.volume.lock().unwrap().free = free;
    }

    /// Checks once and returns the pauses and resumes it made.
    async fn check(&mut self) -> Vec<String> {
        self.guard.check().await;
        let calls = std::mem::take(&mut self.volume.lock().unwrap().calls);
        calls
            .into_iter()
            .filter(|call| !call.starts_with("free"))
            .collect()
    }

    fn record(&self) -> Option<Vec<String>> {
        let raw = std::fs::read_to_string(self.dir.path().join("space-paused")).ok()?;
        Some(raw.lines().map(ToOwned::to_owned).collect())
    }

    fn disk(&self) -> DiskState {
        self.status.get().unwrap().disk
    }
}

#[tokio::test]
async fn below_the_reserve_only_downloading_torrents_are_paused_and_recorded() {
    let mut guarded = Guarded::new(None).await;
    guarded.torrents(&[("aaa", true), ("bbb", false), ("ddd", true)]);
    guarded.free(Some(RESERVE - 1));
    assert_eq!(guarded.check().await, ["pause aaa", "pause ddd"]);
    assert_eq!(guarded.record().unwrap(), ["aaa", "ddd"]);
    assert_eq!(
        guarded.disk(),
        DiskState::Low {
            free: "5.0 GB".to_owned(),
            reserve: "5 GB".to_owned()
        }
    );
    // The client is not blocked by it.
    assert_eq!(guarded.status.get().unwrap().blocking_reason(), None);

    // One that starts downloading while low is paused too.
    guarded.torrents(&[("new", true)]);
    assert_eq!(guarded.check().await, ["pause new"]);
}

#[tokio::test]
async fn nothing_changes_between_the_reserve_and_one_gib_above_it() {
    let mut guarded = Guarded::new(None).await;
    guarded.torrents(&[("aaa", true), ("bbb", false)]);
    guarded.free(Some(RESERVE + GIB / 2));
    assert!(guarded.check().await.is_empty());
    assert_eq!((guarded.record(), guarded.disk()), (None, DiskState::Ok));

    guarded.free(Some(1));
    assert_eq!(guarded.check().await, ["pause aaa"]);
    guarded.free(Some(RESERVE + GIB));
    assert!(guarded.check().await.is_empty());
    assert_eq!(guarded.record().unwrap(), ["aaa"]);
    assert!(matches!(guarded.disk(), DiskState::Low { .. }));

    // Above it, exactly the recorded ones resume.
    guarded.free(Some(RESERVE + GIB + 1));
    assert_eq!(guarded.check().await, ["resume aaa"]);
    assert_eq!((guarded.record(), guarded.disk()), (None, DiskState::Ok));
}

#[tokio::test]
async fn a_torrent_resumed_by_hand_while_low_is_left_alone_until_the_next_crossing() {
    let mut guarded = Guarded::new(None).await;
    guarded.torrents(&[("aaa", true), ("bbb", true)]);
    guarded.free(Some(1));
    assert_eq!(guarded.check().await.len(), 2);

    guarded.torrents(&[("aaa", true), ("bbb", false)]);
    assert!(guarded.check().await.is_empty());
    assert!(guarded.check().await.is_empty());
    assert_eq!(guarded.record().unwrap(), ["bbb"]);

    guarded.free(Some(100 * GIB));
    assert_eq!(guarded.check().await, ["resume bbb"]);
    guarded.free(Some(1));
    assert_eq!(guarded.check().await, ["pause aaa", "pause bbb"]);
}

#[tokio::test]
async fn the_record_survives_a_restart_and_drops_removed_torrents() {
    let mut guarded = Guarded::new(Some("aaa\ngone\n")).await;
    guarded.torrents(&[("aaa", false), ("ccc", false)]);
    assert_eq!(guarded.check().await, ["resume aaa"]);
    assert_eq!(guarded.record(), None);

    // A reserve of 0 turns the guard off and never measures.
    let mut off = Guarded::new(Some("aaa\n")).await;
    off.torrents(&[("aaa", false), ("bbb", true)]);
    off.volume.lock().unwrap().reserve = 0;
    off.guard.check().await;
    assert_eq!(off.volume.lock().unwrap().calls, ["resume aaa"]);
}

#[tokio::test]
async fn an_unmeasurable_volume_or_a_blocked_client_changes_no_torrent() {
    let mut guarded = Guarded::new(Some("aaa\n")).await;
    guarded.torrents(&[("aaa", false), ("bbb", true)]);
    guarded.free(None);
    assert!(guarded.check().await.is_empty());
    assert_eq!(guarded.record().unwrap(), ["aaa"]);

    guarded.free(Some(1));
    guarded
        .status
        .update(|status| status.engine = EngineState::Starting);
    assert!(guarded.check().await.is_empty());
    assert!(matches!(guarded.disk(), DiskState::Low { .. }));
    guarded
        .status
        .update(|status| status.engine = EngineState::Running);
    guarded.volume.lock().unwrap().torrents = None;
    assert!(guarded.check().await.is_empty(), "the listing failed");
    guarded.torrents(&[("bbb", true)]);
    assert_eq!(guarded.check().await, ["pause bbb"]);
}

#[tokio::test]
async fn a_changed_reserve_applies_and_a_failed_record_write_is_retried() {
    let mut guarded = Guarded::new(None).await;
    guarded.torrents(&[("aaa", true)]);
    guarded.free(Some(RESERVE + 3 * GIB));
    assert!(guarded.check().await.is_empty());
    {
        let mut volume = guarded.volume.lock().unwrap();
        volume.reserve = 20_000_000_000;
        volume.fail_writes = true;
    }
    assert_eq!(guarded.check().await, ["pause aaa"]);
    assert_eq!(guarded.record(), None);
    // Nothing is downloading and the volume cannot be measured any more, yet
    // the pending write lands.
    guarded.volume.lock().unwrap().fail_writes = false;
    guarded.free(None);
    guarded.check().await;
    assert_eq!(guarded.record().unwrap(), ["aaa"]);
}

// ── A fake rqbit API ───────────────────────────────────────────────────────

const HASH: &str = "abcdef0123456789abcdef0123456789abcdef01";

#[derive(Clone)]
struct Torrent {
    state: &'static str,
    finished: bool,
    uploaded: u64,
    /// Name, length and bytes had.
    files: Vec<(String, u64, u64)>,
    fail: bool,
    /// What its `.torrent` file says; `None` when it cannot be read.
    private: Option<bool>,
}

#[derive(Clone)]
struct Rqbit {
    folder: PathBuf,
    torrents: Arc<Mutex<HashMap<String, Torrent>>>,
    calls: Arc<Mutex<Vec<String>>>,
}

fn details(rqbit: &Rqbit, id: &str, torrent: &Torrent) -> Value {
    let files: Vec<Value> = torrent
        .files
        .iter()
        .map(|(name, length, _)| {
            let components: Vec<&str> = name.split('/').collect();
            json!({ "name": name, "components": components, "length": length, "included": true })
        })
        .collect();
    json!({
        "info_hash": id,
        "name": "Pack",
        "output_folder": rqbit.folder.to_string_lossy(),
        "files": files,
    })
}

fn stats(torrent: &Torrent) -> Value {
    let had: Vec<u64> = torrent.files.iter().map(|(_, _, had)| *had).collect();
    json!({
        "state": torrent.state,
        "finished": torrent.finished,
        "total_bytes": torrent.files.iter().map(|(_, length, _)| length).sum::<u64>(),
        "progress_bytes": had.iter().sum::<u64>(),
        "uploaded_bytes": torrent.uploaded,
        "file_progress": had,
        "live": null,
    })
}

async fn list(State(rqbit): State<Rqbit>, headers: HeaderMap) -> Result<Json<Value>, StatusCode> {
    // "mydia:secret"
    if headers
        .get("authorization")
        .map(axum::http::HeaderValue::as_bytes)
        != Some(b"Basic bXlkaWE6c2VjcmV0")
    {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let torrents = rqbit.torrents.lock().unwrap();
    let all: Vec<Value> = torrents
        .iter()
        .map(|(id, torrent)| {
            let mut one = details(&rqbit, id, torrent);
            one["stats"] = stats(torrent);
            one["stats"]["file_progress"] = Value::Null;
            one
        })
        .collect();
    Ok(Json(json!({ "torrents": all })))
}

async fn one(
    State(rqbit): State<Rqbit>,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    rqbit.calls.lock().unwrap().push("details".to_owned());
    let torrents = rqbit.torrents.lock().unwrap();
    let torrent = torrents.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    if torrent.fail {
        return Err(StatusCode::INTERNAL_SERVER_ERROR);
    }
    Ok(Json(details(&rqbit, &id, torrent)))
}

async fn one_stats(
    State(rqbit): State<Rqbit>,
    Path(id): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    let torrents = rqbit.torrents.lock().unwrap();
    torrents
        .get(&id)
        .map(|torrent| Json(stats(torrent)))
        .ok_or(StatusCode::NOT_FOUND)
}

async fn torrent_file(
    State(rqbit): State<Rqbit>,
    Path(id): Path<String>,
) -> Result<&'static str, StatusCode> {
    let torrents = rqbit.torrents.lock().unwrap();
    match torrents.get(&id).and_then(|torrent| torrent.private) {
        Some(true) => Ok("d4:infod4:name1:a7:privatei1eee"),
        Some(false) => Ok("d4:infod4:name1:aee"),
        None => Err(StatusCode::NOT_FOUND),
    }
}

async fn action(
    State(rqbit): State<Rqbit>,
    Path((id, action)): Path<(String, String)>,
    body: String,
) -> StatusCode {
    let failing = rqbit
        .torrents
        .lock()
        .unwrap()
        .get(&id)
        .is_none_or(|torrent| torrent.fail);
    rqbit.calls.lock().unwrap().push(format!("{action} {body}"));
    if failing {
        StatusCode::INTERNAL_SERVER_ERROR
    } else {
        StatusCode::OK
    }
}

struct Rig {
    ctx: Ctx,
    rqbit: Rqbit,
    port: u16,
}

impl Rig {
    async fn new(ctx: Ctx) -> Self {
        let rqbit = Rqbit {
            folder: "/dl".into(),
            torrents: Arc::default(),
            calls: Arc::default(),
        };
        Self::with(ctx, rqbit).await
    }

    async fn with(ctx: Ctx, rqbit: Rqbit) -> Self {
        let app = Router::new()
            .route("/torrents", get(list))
            .route("/torrents/{id}", get(one))
            .route("/torrents/{id}/stats/v1", get(one_stats))
            .route("/torrents/{id}/metadata", get(torrent_file))
            .route("/torrents/{id}/{action}", post(action))
            .with_state(rqbit.clone());
        let url = spawn_router(app).await;
        let port = url.rsplit(':').next().unwrap().parse().unwrap();
        let rig = Self { ctx, rqbit, port };
        rig.target(&Section::default());
        rig.service().built_in().status_cell().set(Some(Status {
            engine: EngineState::Running,
            ..Status::default()
        }));
        rig
    }

    fn service(&self) -> &Downloads {
        &self.ctx.service
    }

    /// Runs the client with the section's seeding target.
    fn target(&self, section: &Section) {
        let section = Section {
            enabled: Some(true),
            api_port: Some(self.port),
            ..section.clone()
        };
        let probe = SystemProbe {
            rqbit_path: "rqbit".to_owned(),
        };
        let config = BuiltInConfig::from_section(
            &section,
            &HashMap::new(),
            OtherClients::NONE,
            None,
            &probe,
        );
        self.service().built_in().put_runtime(Some(Runtime {
            credentials: Credentials {
                username: "mydia".to_owned(),
                password: "secret".to_owned(),
            },
            config: Arc::new(config),
        }));
    }

    fn put(&self, id: &str, torrent: Torrent) {
        self.rqbit
            .torrents
            .lock()
            .unwrap()
            .insert(id.to_owned(), torrent);
    }

    /// The POSTs and per-torrent reads since the last call.
    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.rqbit.calls.lock().unwrap())
    }

    async fn download(&self, id: &str, metadata: Value) -> Uuid {
        self.service()
            .create_download(NewDownload {
                title: "Pack".to_owned(),
                download_client: Some("Built-in".to_owned()),
                download_client_id: Some(id.to_owned()),
                metadata: Some(metadata),
                ..NewDownload::default()
            })
            .await
            .unwrap()
            .id
            .0
    }

    async fn view(&self, id: Uuid) -> DownloadView {
        self.service().download_view(id).await.unwrap()
    }

    async fn metadata(&self, id: Uuid, key: &str) -> Option<Value> {
        self.view(id).await.metadata.get(key).cloned()
    }

    async fn mark_imported(&self, id: Uuid) {
        let row = self.service().get_download(id).await.unwrap().unwrap();
        self.service()
            .update_download(row, |row| {
                row.imported_at = Set(Some(UtcSeconds::new(Utc::now())));
            })
            .await
            .unwrap();
    }
}

const BIG: u64 = 1_500_000_000;

fn downloading(files: &[(&str, u64, u64)]) -> Torrent {
    Torrent {
        state: "live",
        finished: false,
        uploaded: 0,
        files: files
            .iter()
            .map(|(name, length, had)| ((*name).to_owned(), *length, *had))
            .collect(),
        fail: false,
        private: Some(false),
    }
}

fn with_junk() -> Torrent {
    downloading(&[("Show.S01E01.mkv", BIG, 0), ("release.nfo", 2000, 0)])
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "test: small positive ratios"
)]
fn seeding(ratio: f64) -> Torrent {
    Torrent {
        finished: true,
        uploaded: (1000.0 * ratio) as u64,
        ..downloading(&[("a.mkv", 1000, 1000)])
    }
}

// ── File selection ─────────────────────────────────────────────────────────

#[tokio::test]
async fn junk_files_are_deselected_once() {
    for backend in backends() {
        let rig = Rig::new(ctx(backend).await).await;
        let id = rig.download(HASH, json!({})).await;

        // A magnet without metadata has no files yet.
        rig.put(HASH, downloading(&[]));
        let view = rig.view(id).await;
        let apply =
            async |view: &DownloadView| rig.service().apply_file_selection_policy(view).await;
        assert_eq!(apply(&view).await.unwrap(), SelectionOutcome::Waiting);
        assert_eq!(rig.metadata(id, "file_selection").await, None);

        rig.put(HASH, with_junk());
        rig.calls();
        assert_eq!(apply(&view).await.unwrap(), SelectionOutcome::Applied);
        assert!(
            rig.calls()
                .contains(&"update_only_files {\"only_files\":[0]}".to_owned())
        );
        assert_eq!(
            rig.metadata(id, "file_selection").await,
            Some(json!({ "source": "auto", "skipped": 1 }))
        );
        let view = rig.view(id).await;
        rig.calls();
        assert_eq!(apply(&view).await.unwrap(), SelectionOutcome::Done);
        assert!(rig.calls().is_empty());

        // Nothing to skip is recorded without a write to the client.
        rig.put("b", downloading(&[("b.mkv", BIG, 0)]));
        let clean = rig.download("b", json!({})).await;
        let view = rig.view(clean).await;
        assert_eq!(apply(&view).await.unwrap(), SelectionOutcome::NothingToSkip);
        assert_eq!(rig.calls(), ["details"]);
        // While the client checks the files it is not asked.
        let checking = DownloadView {
            status: "checking".to_owned(),
            metadata: json!({}),
            ..view
        };
        assert_eq!(apply(&checking).await.unwrap(), SelectionOutcome::Waiting);
        assert!(rig.calls().is_empty());
    }
}

#[tokio::test]
async fn a_choice_or_import_made_after_the_poll_is_never_overridden() {
    let rig = Rig::new(ctx(mydia_db::Backend::Sqlite).await).await;
    rig.put(HASH, with_junk());
    let id = rig.download(HASH, json!({})).await;
    let before = rig.view(id).await;
    rig.service().save_torrent_files(id, &[0, 1]).await.unwrap();
    rig.calls();
    let outcome = rig.service().apply_file_selection_policy(&before).await;
    assert_eq!(outcome.unwrap(), SelectionOutcome::Done);
    assert_eq!(rig.calls(), ["details"], "no write");

    // Nor by a failure that comes after it.
    rig.put(
        HASH,
        Torrent {
            fail: true,
            private: Some(false),
            ..with_junk()
        },
    );
    assert!(
        rig.service()
            .apply_file_selection_policy(&before)
            .await
            .is_err()
    );
    assert_eq!(
        rig.metadata(id, "file_selection").await,
        Some(json!({ "source": "manual" }))
    );

    rig.put("b", with_junk());
    let imported = rig.download("b", json!({})).await;
    let before = rig.view(imported).await;
    rig.mark_imported(imported).await;
    let outcome = rig.service().apply_file_selection_policy(&before).await;
    assert_eq!(outcome.unwrap(), SelectionOutcome::Done);
    assert_eq!(rig.metadata(imported, "file_selection").await, None);
}

#[tokio::test]
async fn the_selection_gives_up_after_three_failures() {
    let rig = Rig::new(ctx(mydia_db::Backend::Sqlite).await).await;
    rig.put(
        HASH,
        Torrent {
            fail: true,
            private: Some(false),
            ..with_junk()
        },
    );
    let id = rig.download(HASH, json!({})).await;
    for expected in [
        json!({ "source": "auto_pending", "attempts": 1 }),
        json!({ "source": "auto_pending", "attempts": 2 }),
        json!({ "source": "auto_failed", "attempts": 3 }),
    ] {
        let view = rig.view(id).await;
        assert!(
            rig.service()
                .apply_file_selection_policy(&view)
                .await
                .is_err()
        );
        assert_eq!(rig.metadata(id, "file_selection").await, Some(expected));
    }
    let view = rig.view(id).await;
    let outcome = rig.service().apply_file_selection_policy(&view).await;
    assert_eq!(outcome.unwrap(), SelectionOutcome::Done);
}

#[tokio::test]
async fn the_operator_chooses_files_until_the_import() {
    for backend in backends() {
        let rig = Rig::new(ctx(backend).await).await;
        rig.put(HASH, downloading(&[("x.mkv", BIG, 5), ("x.srt", 10, 0)]));
        let id = rig.download(HASH, json!({})).await;
        let row = async || rig.service().get_download(id).await.unwrap().unwrap();
        let (files, editable) = rig.service().torrent_files(&row().await).await.unwrap();
        assert!(editable);
        assert_eq!(files.len(), 2);
        assert_eq!((files[0].index, files[0].path.as_str()), (0, "x.mkv"));

        for refused in [vec![1], vec![], vec![7]] {
            assert!(matches!(
                rig.service().save_torrent_files(id, &refused).await,
                Err(TorrentFilesError::NoImportableFile)
            ));
        }
        rig.calls();
        rig.service().save_torrent_files(id, &[0]).await.unwrap();
        assert!(
            rig.calls()
                .contains(&"update_only_files {\"only_files\":[0]}".to_owned())
        );
        assert_eq!(
            rig.metadata(id, "file_selection").await,
            Some(json!({ "source": "manual" }))
        );
        rig.mark_imported(id).await;
        assert!(matches!(
            rig.service().save_torrent_files(id, &[0]).await,
            Err(TorrentFilesError::Imported)
        ));
        assert!(!rig.service().torrent_files(&row().await).await.unwrap().1);
    }
}

// ── The seeding target ─────────────────────────────────────────────────────

fn ratio_target(ratio: f64, action: SeedGoalAction) -> Section {
    Section {
        seed_ratio: Some(ratio),
        seed_goal_action: Some(action),
        ..Section::default()
    }
}

#[tokio::test]
async fn a_torrent_that_reached_its_target_is_paused_once() {
    for backend in backends() {
        let rig = Rig::new(ctx(backend).await).await;
        rig.put(HASH, seeding(1.2));
        let id = rig.download(HASH, json!({})).await;
        let now = rig.ctx.clock.now();
        let apply = async |view: &DownloadView| {
            rig.service().apply_seeding_policy(view, now).await.unwrap()
        };

        // Without a target nothing happens and no goal is shown.
        let view = rig.view(id).await;
        assert_eq!(view.status, "seeding");
        assert_eq!(view.seeding_goal, None);
        assert_eq!(apply(&view).await, SeedingOutcome::Noop);

        rig.target(&ratio_target(1.5, SeedGoalAction::Pause));
        let view = rig.view(id).await;
        let goal = view.seeding_goal.clone().unwrap();
        assert_eq!((goal.target_ratio, goal.ratio), (Some(1.5), Some(1.2)));
        assert!(!goal.met && !goal.target_met);
        assert_eq!(apply(&view).await, SeedingOutcome::Noop);

        rig.target(&ratio_target(1.0, SeedGoalAction::Pause));
        let view = rig.view(id).await;
        assert!(view.seeding_goal.clone().unwrap().met);
        rig.calls();
        assert_eq!(apply(&view).await, SeedingOutcome::Paused);
        assert_eq!(rig.calls(), ["pause "]);
        assert!(rig.metadata(id, "seeding_goal_reached_at").await.is_some());
        // Resumed by the operator: not paused again.
        let view = rig.view(id).await;
        assert_eq!(apply(&view).await, SeedingOutcome::Noop);
    }
}

#[tokio::test]
async fn the_tracker_terms_hold_beside_the_target() {
    let rig = Rig::new(ctx(mydia_db::Backend::Sqlite).await).await;
    rig.target(&ratio_target(1.0, SeedGoalAction::Pause));
    rig.put(HASH, seeding(1.2));
    let now = rig.ctx.clock.now();
    let id = rig
        .download(HASH, json!({ "tracker_terms": { "minimum_ratio": 3.0 } }))
        .await;
    let view = rig.view(id).await;
    let goal = view.seeding_goal.clone().unwrap();
    assert_eq!(goal.required_ratio, Some(3.0));
    assert!(goal.target_met && !goal.met);
    let apply =
        async |view: &DownloadView| rig.service().apply_seeding_policy(view, now).await.unwrap();
    assert_eq!(apply(&view).await, SeedingOutcome::Noop);
    rig.put(HASH, seeding(3.0));
    assert_eq!(apply(&rig.view(id).await).await, SeedingOutcome::Paused);

    // A private torrent with unknown rules is never released.
    rig.target(&ratio_target(0.0, SeedGoalAction::Pause));
    rig.put("b", seeding(50.0));
    let private = rig
        .download("b", json!({ "tracker_terms": { "private": true } }))
        .await;
    assert_eq!(apply(&rig.view(private).await).await, SeedingOutcome::Noop);
}

#[tokio::test]
async fn the_remove_action_leaves_imported_rows_to_removal() {
    let rig = Rig::new(ctx(mydia_db::Backend::Sqlite).await).await;
    rig.target(&ratio_target(1.0, SeedGoalAction::Remove));
    rig.put(HASH, seeding(1.2));
    let id = rig.download(HASH, json!({})).await;
    rig.mark_imported(id).await;
    let now = rig.ctx.clock.now();
    let view = rig.view(id).await;
    let apply =
        async |view: &DownloadView| rig.service().apply_seeding_policy(view, now).await.unwrap();
    assert_eq!(apply(&view).await, SeedingOutcome::LeftToRemoval);
    // Removal skips one with files it could not match, so it is paused.
    let unresolved = DownloadView {
        match_status: Some("unresolved_files".to_owned()),
        ..view
    };
    assert_eq!(apply(&unresolved).await, SeedingOutcome::Paused);
}

#[tokio::test]
async fn a_seed_time_target_counts_observed_time_only() {
    let rig = Rig::new(ctx(mydia_db::Backend::Sqlite).await).await;
    rig.target(&Section {
        seed_time: Some(60),
        ..Section::default()
    });
    rig.put(HASH, seeding(0.1));
    let id = rig.download(HASH, json!({})).await;
    let now = rig.ctx.clock.now();
    // Finished three days ago, never observed.
    let old = DownloadView {
        client_completed_at: Some(now - Duration::days(3)),
        ..rig.view(id).await
    };
    let apply =
        async |view: &DownloadView| rig.service().apply_seeding_policy(view, now).await.unwrap();
    assert_eq!(apply(&old).await, SeedingOutcome::Noop);
    let seen = |seconds| DownloadView {
        metadata: json!({ "observed_seeding": { "seconds": seconds } }),
        ..old.clone()
    };
    assert_eq!(apply(&seen(3599)).await, SeedingOutcome::Noop);
    assert_eq!(apply(&seen(3600)).await, SeedingOutcome::Paused);
}

/// The monitor runs both policies on the built-in client's rows; one whose
/// client calls fail does not stop the others.
#[tokio::test]
async fn the_monitor_applies_the_policies() {
    let rig = Rig::new(ctx(mydia_db::Backend::Sqlite).await).await;
    rig.target(&ratio_target(1.0, SeedGoalAction::Pause));
    rig.put(
        "bad",
        Torrent {
            fail: true,
            private: Some(false),
            ..seeding(9.0)
        },
    );
    rig.put("good", seeding(1.2));
    rig.put("junk", with_junk());
    let bad = rig.download("bad", json!({})).await;
    let good = rig.download("good", json!({})).await;
    let junk = rig.download("junk", json!({})).await;
    let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 3);
    let outcome = DownloadMonitor::new(rig.service().clone())
        .perform(&job)
        .await;
    assert_eq!(outcome, Outcome::Ok);
    let stamp = "seeding_goal_reached_at";
    assert_eq!(rig.metadata(bad, stamp).await, None);
    assert!(rig.metadata(good, stamp).await.is_some());
    assert_eq!(
        rig.metadata(junk, "file_selection").await,
        Some(json!({ "source": "auto", "skipped": 1 }))
    );
}

// ── Early import ───────────────────────────────────────────────────────────

#[tokio::test]
async fn finished_files_of_a_running_download_are_imported_early() {
    for backend in backends() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["e00.mkv", "e01.mkv"] {
            std::fs::write(dir.path().join(name), "x").unwrap();
        }
        let rqbit = Rqbit {
            folder: dir.path().to_path_buf(),
            torrents: Arc::default(),
            calls: Arc::default(),
        };
        let rig = Rig::with(ctx(backend).await, rqbit).await;
        rig.put(
            HASH,
            downloading(&[("e00.mkv", 100, 100), ("e01.mkv", 100, 3)]),
        );
        let episodes = json!({ "file_episodes": { "0": "ep-a", "1": "ep-b" } });
        let id = rig.download(HASH, episodes).await;
        // The clients' list carries no file progress, so it is fetched.
        rig.download("other", json!({})).await;
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 3);
        DownloadMonitor::new(rig.service().clone())
            .perform(&job)
            .await;
        let path = mydia_core::paths::to_stored(&dir.path().join("e00.mkv"));
        let imports: Vec<_> = job_rows(&rig.ctx.db)
            .await
            .into_iter()
            .filter(|(worker, ..)| worker == "Mydia.Jobs.MediaImport")
            .collect();
        assert_eq!(imports.len(), 1, "{imports:?}");
        assert_eq!(imports[0].1, "early_import");
        let args = &imports[0].3;
        assert_eq!(args["download_id"], json!(id));
        assert_eq!(args["partial"], json!(true));
        assert_eq!(
            args["target_files"],
            json!([{ "path": path, "episode_id": "ep-a" }])
        );
    }
}

#[tokio::test]
async fn only_complete_unimported_files_with_an_episode_are_ready() {
    let dir = tempfile::tempdir().unwrap();
    let path =
        |index: u32| mydia_core::paths::to_stored(&dir.path().join(format!("e0{index}.mkv")));
    std::fs::write(dir.path().join("e00.mkv"), "x").unwrap();
    let rig = Rig::new(ctx_with_env(mydia_db::Backend::Sqlite, &[]).await).await;
    rig.put(HASH, downloading(&[("a.mkv", 1, 0)]));
    let id = rig.download(HASH, json!({})).await;
    let file = |index, have| FileProgress {
        index,
        path: path(index),
        length: 100,
        have,
    };
    let base = rig.view(id).await;
    let ready = async |metadata: Value, progress: &[FileProgress]| {
        let view = DownloadView {
            metadata,
            ..base.clone()
        };
        rig.service().ready_targets(&view, progress).await.unwrap()
    };
    let episodes = json!({ "0": "ep-a", "1": "ep-b" });
    let plain = json!({ "file_episodes": episodes });
    let both = [file(0, 100), file(1, 40)];
    assert_eq!(ready(plain.clone(), &both).await.len(), 1);
    assert!(
        ready(plain.clone(), &[file(0, 99), file(1, 40)])
            .await
            .is_empty()
    );
    // e01.mkv is complete but not on this host.
    assert!(
        ready(plain.clone(), &[file(0, 1), file(1, 100)])
            .await
            .is_empty()
    );
    // A single file is left to the full import.
    assert!(ready(plain, &[file(0, 100)]).await.is_empty());
    for key in ["early_imported_paths", "early_import_failed_paths"] {
        let done = json!({ "file_episodes": episodes, key: [path(0)] });
        assert!(ready(done, &both).await.is_empty(), "{key}");
    }
    let unknown = json!({ "file_episodes": { "1": "ep-b" } });
    assert!(ready(unknown, &both).await.is_empty());
    assert!(ready(json!({}), &both).await.is_empty());
}

#[tokio::test]
async fn low_space_shows_on_the_pages_and_as_a_health_alert() {
    let rig = Rig::new(ctx(mydia_db::Backend::Sqlite).await).await;
    assert_eq!(rig.service().built_in_low_disk(), None);
    rig.service().built_in().status_cell().update(|status| {
        status.disk = DiskState::Low {
            free: "1.2 GB".to_owned(),
            reserve: "5 GB".to_owned(),
        };
    });
    let banner = rig.service().built_in_low_disk().unwrap();
    assert!(banner.contains("1.2 GB free, 5 GB kept free"), "{banner}");
    let seen = rig.service().observations().await.unwrap();
    assert_eq!(seen.blocked, None);
    assert_eq!(
        seen.low_disk.unwrap().detail.as_deref(),
        Some("Free space is 1.2 GB, below the 5 GB reserve. Downloads are paused.")
    );
}

#[tokio::test]
async fn remove_after_import_needs_known_rules_or_a_public_torrent() {
    let rig = Rig::new(ctx(mydia_db::Backend::Sqlite).await).await;
    let met = json!({ "tracker_terms": { "private": true, "minimum_ratio": 0.1 } });
    let unmet = json!({ "tracker_terms": { "private": true, "minimum_ratio": 9.0 } });
    let none = json!({});
    let paused = Torrent {
        state: "paused",
        ..seeding(1.0)
    };
    // Whether it goes without a target, and with a ratio target of 2.0 (its own
    // ratio is 1.0) and of 0.5.
    let cases = [
        (
            "public",
            Some(false),
            &none,
            seeding(1.0),
            [true, false, true],
        ),
        ("private", Some(true), &none, seeding(1.0), [false; 3]),
        ("stopped", Some(true), &none, paused, [false; 3]),
        ("unreadable", None, &none, seeding(1.0), [false; 3]),
        ("met", Some(true), &met, seeding(1.0), [true, false, true]),
        ("unmet", Some(true), &unmet, seeding(1.0), [false; 3]),
    ];
    let targets = [None, Some("2.0"), Some("0.5")];
    for (case, private, terms, torrent, expected) in cases {
        for (target, removed) in targets.into_iter().zip(expected) {
            let hash = format!("{case}-{}", target.unwrap_or("none"));
            rig.put(
                &hash,
                Torrent {
                    private,
                    ..torrent.clone()
                },
            );
            let id = rig.download(&hash, terms.clone()).await;
            rig.mark_imported(id).await;
            let section = |action| Section {
                seed_ratio: target.map(|ratio| ratio.parse().unwrap()),
                seed_goal_action: Some(action),
                ..Section::default()
            };
            let pending = async || {
                let rows = rig.service().pending_client_removals().await.unwrap();
                rows.into_iter().find(|row| row.id.0 == id)
            };
            rig.target(&section(SeedGoalAction::Pause));
            assert!(pending().await.is_none(), "{hash}: the switch is off");
            rig.target(&section(SeedGoalAction::Remove));
            let row = pending().await.unwrap();
            let configs = rig.service().list_client_configs().await.unwrap();
            let result = rig
                .service()
                .finish_pending_client_removal(&row, &configs)
                .await
                .unwrap();
            let expected = if removed {
                RemovalResult::Removed
            } else {
                RemovalResult::StillSeeding
            };
            assert_eq!(result, expected, "{hash}");
        }
    }
}

#[tokio::test]
async fn torrents_imported_before_the_upgrade_go_only_at_a_target() {
    for backend in backends() {
        let rig = Rig::new(ctx(backend).await).await;
        let upgraded = Utc::now() + Duration::hours(1);
        upgraded_at(&rig.ctx, upgraded).await;
        let met = json!({ "tracker_terms": { "private": true, "minimum_ratio": 0.1 } });
        for (rules, terms) in [("none", json!({})), ("met", met)] {
            // Their own ratio is 1.0.
            for (target, removed) in [(None, false), (Some(2.0), false), (Some(0.5), true)] {
                let hash = format!("{rules}-{target:?}");
                rig.put(
                    &hash,
                    Torrent {
                        private: Some(false),
                        ..seeding(1.0)
                    },
                );
                let id = rig.download(&hash, terms.clone()).await;
                rig.mark_imported(id).await;
                rig.target(&Section {
                    seed_ratio: target,
                    seed_goal_action: Some(SeedGoalAction::Remove),
                    ..Section::default()
                });
                let finish = async || {
                    let row = rig.service().get_download(id).await.unwrap().unwrap();
                    let configs = rig.service().list_client_configs().await.unwrap();
                    rig.service()
                        .finish_pending_client_removal(&row, &configs)
                        .await
                        .unwrap()
                };
                let result = finish().await;
                assert_eq!(result == RemovalResult::Removed, removed, "{hash}");
                if target.is_none() {
                    // The same torrent goes once it is imported after the upgrade.
                    let row = rig.service().get_download(id).await.unwrap().unwrap();
                    rig.service()
                        .update_download(row, |row| {
                            let since = upgraded + Duration::seconds(1);
                            row.imported_at = Set(Some(UtcSeconds::new(since)));
                        })
                        .await
                        .unwrap();
                    assert_eq!(finish().await, RemovalResult::Removed, "{hash}");
                }
            }
        }
    }
}

//! Media segment detection (Elixir `Mydia.Library.SegmentDetection`,
//! `Mydia.Jobs.SegmentDetection`, `Mydia.Jobs.SegmentDetectionScheduler`):
//! intro and credits spans of TV episodes, found season by season from
//! chapter markers, then audio-fingerprint correlation across the season,
//! then black-frame refinement of the credits end. Results land in
//! `media_segments`; per-file progress in `media_files.segment_analysis_*`.

pub mod boundary;
pub mod cache;
pub mod chapters;
pub mod correlator;
pub mod fingerprint;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use mydia_core::clock::Clock;
use mydia_db::types::{DbFloat, DbUuid, UtcSeconds};
use mydia_db::{Db, DbError};
use mydia_http::AppState;
use mydia_jobs::{
    CronEntry, Job, Jobs, Outcome, Unique, UniqueField, UniqueStates, Worker, WorkerDef,
};
use mydia_media::{MediaError, Tools};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ActiveValue::Set, ColumnTrait as _, EntityTrait as _, JoinType,
    QueryFilter as _, QueryOrder as _, QuerySelect as _, RelationDef, RelationTrait as _,
};
use serde_json::json;
use uuid::Uuid;

use self::cache::Cache;
use self::fingerprint::{Fingerprinter, FpResult, Fpcalc};
use crate::Library;
use crate::entities::{episodes, media_files, media_segments};
use crate::files::{FileMeta, absolute_path, generated_media_base};
use crate::hooks::LibraryPathDirectory;
use crate::storage::{is_s3_path, redact_text};

/// The queue segment detection runs on (`Mydia.Player`'s `@player_queues`).
pub const SEGMENTS_QUEUE: &str = "segments";

/// `Mydia.Jobs.SegmentDetection`: one season, args
/// `{"media_item_id", "season_number"}`.
pub const SEGMENT_DETECTION: WorkerDef = WorkerDef::new("Mydia.Jobs.SegmentDetection")
    .queue(SEGMENTS_QUEUE)
    .max_attempts(3)
    .unique(
        Unique::new()
            .period(300)
            .fields(&[UniqueField::Worker, UniqueField::Args])
            .states(UniqueStates::Incomplete),
    );

/// `Mydia.Jobs.SegmentDetectionScheduler`, cron `*/5 * * * *`.
pub const SEGMENT_DETECTION_SCHEDULER: WorkerDef =
    WorkerDef::new("Mydia.Jobs.SegmentDetectionScheduler")
        .queue(SEGMENTS_QUEUE)
        .max_attempts(1)
        .unique(
            Unique::new()
                .period(300)
                .fields(&[UniqueField::Worker])
                .states(UniqueStates::Incomplete),
        );

/// Failures a file may have before it is `failed` (`max_attempts/0`).
pub const MAX_ATTEMPTS: i32 = 3;
/// Seasons enqueued per scheduler tick.
pub const SEASONS_PER_TICK: u64 = 20;

const INTRO_WINDOW_MAX_S: f64 = 15.0 * 60.0;
const INTRO_WINDOW_FRACTION: f64 = 0.4;
const CREDITS_WINDOW_MAX_S: f64 = 10.0 * 60.0;
const CREDITS_WINDOW_FRACTION: f64 = 0.3;
const MIN_INTRO_S: f64 = 15.0;
const MIN_CREDITS_S: f64 = 20.0;
const PARTNER_COUNT: usize = 5;
const MIN_AGREEING: usize = 2;
const AGREE_TOLERANCE_MS: i64 = 2_000;
const SEGMENT_TYPES: [&str; 2] = ["intro", "credits"];
/// Sources this module writes; `.edl` commercial breaks are not touched.
const DETECTED_SOURCES: [&str; 2] = ["chapters", "fingerprint"];
/// `MediaSegment.changeset/2`'s inclusion lists.
const ALL_TYPES: [&str; 3] = ["intro", "credits", "commercial"];
const ALL_SOURCES: [&str; 3] = ["chapters", "fingerprint", "edl"];

/// Why a detection step failed. [`SegError::elixir`] is the text Elixir
/// stores in `last_segment_analysis_error` (`inspect/1` of its reason).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SegError {
    /// An atom reason such as `:path_not_resolved`.
    Atom(&'static str),
    // SIMPLIFIED(job:Mydia.Jobs.SegmentDetection): `mydia-media` reports no exit
    // code for ffmpeg, so a stored ffmpeg failure is `{:tag, output}` where Elixir
    // stores `{:tag, exit_code, output}`; a full port exposes the exit status.
    /// A tool's `{:tag, exit_code, output}` tuple. `mydia-media` reports
    /// no exit code for ffmpeg, so ffmpeg failures are `{:tag, output}`.
    Tool {
        tag: &'static str,
        code: Option<i32>,
        output: String,
    },
    Other(String),
}

impl SegError {
    #[must_use]
    pub fn elixir(&self) -> String {
        match self {
            SegError::Atom(a) => format!(":{a}"),
            SegError::Tool {
                tag,
                code: Some(code),
                output,
            } => format!("{{:{tag}, {code}, {}}}", inspect_string(output)),
            SegError::Tool {
                tag,
                code: None,
                output,
            } => format!("{{:{tag}, {}}}", inspect_string(output)),
            SegError::Other(s) => inspect_string(s),
        }
    }

    pub(crate) fn from_media(tool: &'static str) -> impl Fn(MediaError) -> SegError {
        move |e| match e {
            MediaError::ToolMissing(_) => SegError::Atom(if tool == "ffprobe" {
                "ffprobe_not_found"
            } else {
                "ffmpeg_not_found"
            }),
            MediaError::Timeout => SegError::Atom("timeout"),
            MediaError::Failed { stderr_tail } => SegError::Tool {
                tag: if tool == "ffprobe" {
                    "ffprobe_error"
                } else {
                    "ffmpeg_error"
                },
                code: None,
                output: redact_text(&stderr_tail.join("\n")),
            },
            other => SegError::Other(redact_text(&other.to_string())),
        }
    }
}

/// Elixir's `inspect/1` of a binary.
fn inspect_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '#' => out.push('#'),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// One matched span in ms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start_ms: i64,
    pub end_ms: i64,
}

/// [`consensus`]'s result.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Consensus {
    pub start_ms: i64,
    pub end_ms: i64,
    pub confidence: f64,
}

/// Combines per-partner matches (`consensus/2`): the largest cluster of
/// starts within 2 s must hold at least two matches; start and end are the
/// cluster's medians, confidence its share of `attempted`.
#[must_use]
pub fn consensus(matches: &[Span], attempted: usize) -> Option<Consensus> {
    let agreeing: Vec<Span> = matches
        .iter()
        .map(|anchor| {
            matches
                .iter()
                .filter(|m| (m.start_ms - anchor.start_ms).abs() <= AGREE_TOLERANCE_MS)
                .copied()
                .collect::<Vec<_>>()
        })
        .fold(
            Vec::new(),
            |best, c| if c.len() > best.len() { c } else { best },
        );
    if attempted == 0 || agreeing.len() < MIN_AGREEING {
        return None;
    }
    #[allow(clippy::cast_precision_loss, reason = "partner counts are tiny")]
    let confidence = agreeing.len() as f64 / attempted as f64;
    Some(Consensus {
        start_ms: median(agreeing.iter().map(|m| m.start_ms).collect()),
        end_ms: median(agreeing.iter().map(|m| m.end_ms).collect()),
        confidence,
    })
}

/// Elixir's integer median (`div/2` of the middle pair).
fn median(mut values: Vec<i64>) -> i64 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]).div_euclid(2)
    }
}

/// Correlation partners spread across the season (`partners/3`), never the
/// target itself.
#[must_use]
pub fn partners<T: PartialEq + Clone>(files: &[T], target: &T, count: usize) -> Vec<T> {
    let others: Vec<T> = files.iter().filter(|f| *f != target).cloned().collect();
    if others.len() <= count {
        return others;
    }
    #[allow(clippy::cast_precision_loss, reason = "season sizes are small")]
    let step = others.len() as f64 / count as f64;
    let mut picked: Vec<T> = Vec::new();
    for i in 0..count {
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "trunc of a small non-negative index"
        )]
        let at = (i as f64 * step).trunc() as usize;
        let candidate = others[at].clone();
        if !picked.contains(&candidate) {
            picked.push(candidate);
        }
    }
    picked
}

/// The `(start_s, length_s)` search window of `kind` for a file of
/// `duration` seconds (`window/2`).
#[must_use]
pub fn window(kind: &str, duration: f64) -> (f64, f64) {
    if kind == "intro" {
        (
            0.0,
            INTRO_WINDOW_MAX_S.min(duration * INTRO_WINDOW_FRACTION),
        )
    } else {
        let length = CREDITS_WINDOW_MAX_S.min(duration * CREDITS_WINDOW_FRACTION);
        ((duration - length).max(0.0), length)
    }
}

/// A season file with its resolved local path.
#[derive(Debug, Clone)]
struct SeasonFile {
    row: media_files::Model,
    /// The library root, `s3://backend/prefix` for an object library.
    root: Option<String>,
    path: Option<PathBuf>,
}

impl PartialEq for SeasonFile {
    fn eq(&self, other: &Self) -> bool {
        self.row.id == other.row.id
    }
}

impl SeasonFile {
    fn id(&self) -> Uuid {
        self.row.id.0
    }

    fn duration(&self) -> Option<f64> {
        FileMeta::parse(self.row.metadata.as_deref())
            .duration()
            .filter(|d| *d > 0.0)
    }

    fn pending(&self) -> bool {
        self.row.segment_analysis_state == "pending"
            && self.row.segment_analysis_attempts < MAX_ATTEMPTS
    }
}

/// A season's state for the admin view (`season_status/2`).
#[derive(Debug, Clone, PartialEq)]
pub struct SeasonSummary {
    /// `pending`, `failed`, `detected`, `partial` or `not_found`.
    pub state: &'static str,
    pub files: usize,
    /// Per type: median start and end over the files carrying it.
    pub segments: BTreeMap<String, SegmentSummary>,
    pub sources: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentSummary {
    pub start_ms: i64,
    pub end_ms: i64,
    pub files: usize,
}

fn file_to_episode() -> RelationDef {
    media_files::Relation::Episodes.def()
}

/// Where a [`SegmentDetector`] gets its ffmpeg/ffprobe from. `Auto` resolves
/// them through `mydia_media::find_tool` on each analysis, so a tool
/// provisioned or configured after construction starts working without a
/// restart; `Fixed` is the `with_tools` test seam.
#[derive(Clone)]
enum ToolsSource {
    Auto,
    Fixed(Option<Tools>),
}

impl ToolsSource {
    fn resolve(&self) -> Option<Tools> {
        self.resolve_with(|| Tools::from_env().ok())
    }

    fn resolve_with(&self, auto: impl FnOnce() -> Option<Tools>) -> Option<Tools> {
        match self {
            Self::Auto => auto(),
            Self::Fixed(tools) => tools.clone(),
        }
    }
}

/// The detection service. Cheap to clone.
#[derive(Clone)]
pub struct SegmentDetector {
    db: Db,
    clock: Arc<dyn Clock>,
    paths: Option<Arc<dyn LibraryPathDirectory>>,
    fingerprinter: Arc<dyn Fingerprinter>,
    tools: ToolsSource,
    cache: Cache,
    /// Reads S3 objects through the storage facade (`Storage.media_input/1`).
    library: Option<Library>,
}

impl SegmentDetector {
    /// Resolves ffmpeg/ffprobe per analysis through `mydia_media::find_tool`
    /// (the default generated-media base, no library paths: no file resolves
    /// until [`Self::with_library_paths`]).
    pub fn new(db: Db, clock: Arc<dyn Clock>, fingerprinter: Arc<dyn Fingerprinter>) -> Self {
        Self {
            cache: Cache {
                db: db.clone(),
                base: generated_media_base(),
            },
            db,
            clock,
            paths: None,
            fingerprinter,
            tools: ToolsSource::Auto,
            library: None,
        }
    }

    /// From the server's state: the `LibraryPathDirectory` hook, a
    /// `GeneratedMediaBase` override, and an `Arc<dyn Fingerprinter>`
    /// registered in `Services`, else [`Fpcalc`].
    pub fn from_state(state: &AppState) -> Self {
        let fingerprinter = state
            .services
            .get::<dyn Fingerprinter>()
            .unwrap_or_else(|| Arc::new(Fpcalc));
        let mut d = Self::new(state.db.clone(), state.clock.clone(), fingerprinter);
        d.paths = state.services.get::<dyn LibraryPathDirectory>();
        d.library = Some(Library::from_state(state));
        if let Some(base) = state.services.get::<crate::GeneratedMediaBase>() {
            d.cache.base.clone_from(&base.0);
        }
        d
    }

    #[must_use]
    pub fn with_library_paths(mut self, paths: Arc<dyn LibraryPathDirectory>) -> Self {
        self.paths = Some(paths);
        self
    }

    /// Resolves files on an `s3://` root through `library`'s storage
    /// backends. Without one, only local files resolve.
    #[must_use]
    pub fn with_library(mut self, library: Library) -> Self {
        self.library = Some(library);
        self
    }

    #[must_use]
    pub fn with_generated_media_base(mut self, base: PathBuf) -> Self {
        self.cache.base = base;
        self
    }

    /// Replaces the ffmpeg/ffprobe tools (`None`: neither is available) for
    /// this detector; default detectors resolve tools per analysis.
    #[must_use]
    pub fn with_tools(mut self, tools: Option<Tools>) -> Self {
        self.tools = ToolsSource::Fixed(tools);
        self
    }

    /// The ffmpeg/ffprobe this analysis uses: the fixed `with_tools` seam,
    /// or (default) resolved now through `mydia_media::find_tool`.
    fn tools(&self) -> Option<Tools> {
        self.tools.resolve()
    }

    /// Whether fingerprinting can run (`Fingerprint.available?/0`).
    pub fn available(&self) -> bool {
        self.fingerprinter.available()
    }

    fn now(&self) -> UtcSeconds {
        UtcSeconds::new(self.clock.now())
    }

    /// Seasons with a file waiting on detection, oldest show id first, at
    /// most [`SEASONS_PER_TICK`] (`pending_seasons/0`).
    pub async fn pending_seasons(&self) -> Result<Vec<(Uuid, i32)>, DbError> {
        let rows: Vec<(DbUuid, i32)> = media_files::Entity::find()
            .select_only()
            .column(episodes::Column::MediaItemId)
            .column(episodes::Column::SeasonNumber)
            .join(JoinType::InnerJoin, file_to_episode())
            .filter(media_files::Column::SegmentAnalysisState.eq("pending"))
            .filter(media_files::Column::SegmentAnalysisAttempts.lt(MAX_ATTEMPTS))
            .filter(media_files::Column::AnalyzedAt.is_not_null())
            .filter(media_files::Column::TrashedAt.is_null())
            .group_by(episodes::Column::MediaItemId)
            .group_by(episodes::Column::SeasonNumber)
            .order_by_asc(episodes::Column::MediaItemId)
            .order_by_asc(episodes::Column::SeasonNumber)
            .limit(SEASONS_PER_TICK)
            .into_tuple()
            .all(self.db.conn())
            .await?;
        Ok(rows.into_iter().map(|(id, n)| (id.0, n)).collect())
    }

    /// One scheduler tick: nothing when fingerprinting is unavailable,
    /// else one [`SEGMENT_DETECTION`] job per pending season, inserted one
    /// at a time so the unique options apply. Returns the seasons enqueued.
    pub async fn schedule(&self, jobs: &Jobs) -> Result<usize, String> {
        if !self.available() {
            tracing::debug!("Skipping segment detection: audio fingerprinting is unavailable");
            return Ok(0);
        }
        let seasons = self.pending_seasons().await.map_err(|e| e.to_string())?;
        for (item, season) in &seasons {
            let job = SEGMENT_DETECTION.new_job(json!({
                "media_item_id": item.to_string(),
                "season_number": season,
            }));
            if let Err(e) = jobs.insert(job).await {
                tracing::warn!(media_item_id = %item, season_number = season, error = %e,
                    "Failed to enqueue segment detection");
            }
        }
        Ok(seasons.len())
    }

    /// The season's untrashed files linked by `episode_id`, by episode
    /// number (`season_files/2`).
    async fn season_files(&self, item: Uuid, season: i32) -> Result<Vec<SeasonFile>, DbError> {
        let rows = media_files::Entity::find()
            .join(JoinType::InnerJoin, file_to_episode())
            .filter(episodes::Column::MediaItemId.eq(DbUuid(item)))
            .filter(episodes::Column::SeasonNumber.eq(season))
            .filter(media_files::Column::TrashedAt.is_null())
            .order_by_asc(episodes::Column::EpisodeNumber)
            .order_by_asc(media_files::Column::Id)
            .all(self.db.conn())
            .await?;
        Ok(self.resolve(rows).await)
    }

    async fn resolve(&self, rows: Vec<media_files::Model>) -> Vec<SeasonFile> {
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| r.library_path_id.map(|u| u.0))
            .collect();
        let roots: HashMap<Uuid, String> = match &self.paths {
            Some(paths) if !ids.is_empty() => paths.roots(&ids).await.unwrap_or_default(),
            _ => HashMap::new(),
        };
        rows.into_iter()
            .map(|row| {
                let root = row.library_path_id.and_then(|id| roots.get(&id.0));
                let path = absolute_path(root.map(String::as_str), row.relative_path.as_deref());
                SeasonFile {
                    row,
                    root: root.cloned(),
                    path,
                }
            })
            .collect()
    }

    /// `Storage.media_input/1`: the path ffmpeg reads. A local file's path
    /// when it exists, an S3 object's presigned URL (a missing object or
    /// backend does not resolve).
    async fn input(&self, file: &SeasonFile) -> Option<PathBuf> {
        if let Some(root) = file.root.as_deref().filter(|r| is_s3_path(r)) {
            let rel = file.row.relative_path.as_deref()?;
            let source = self
                .library
                .as_ref()?
                .storage()
                .source(root, rel)
                .await
                .ok()?;
            return source.input().await.ok().map(PathBuf::from);
        }
        let path = file.path.clone()?;
        tokio::fs::metadata(&path).await.ok()?;
        Some(path)
    }

    /// Analyses one season and writes its segments (`analyze_season/2`).
    /// Per-file failures are recorded on the rows; only a database error
    /// fails the call.
    pub async fn analyze_season(&self, item: Uuid, season: i32) -> Result<(), DbError> {
        let files = self.season_files(item, season).await?;
        let ready: Vec<SeasonFile> = files
            .iter()
            .filter(|f| f.duration().is_some())
            .cloned()
            .collect();
        let targets: Vec<SeasonFile> = ready.iter().filter(|f| f.pending()).cloned().collect();

        if targets.is_empty() {
            return Ok(());
        }
        if files.len() < 2 {
            for file in &targets {
                self.analyze_chapters_only(file).await?;
            }
            return Ok(());
        }
        // Too few ready files to reach consensus, and more are coming.
        if ready.len() < MIN_AGREEING + 1 && ready.len() < files.len() {
            return Ok(());
        }
        for file in &targets {
            self.analyze_file(file, &ready).await?;
        }
        Ok(())
    }

    async fn analyze_chapters_only(&self, file: &SeasonFile) -> Result<(), DbError> {
        let found = self.chapter_segments(file).await;
        if found.is_empty() {
            self.mark(file, "not_found").await
        } else {
            self.write_chapter_segments(file, &found).await?;
            self.mark(file, "detected").await
        }
    }

    async fn analyze_file(&self, file: &SeasonFile, ready: &[SeasonFile]) -> Result<(), DbError> {
        let found = self.chapter_segments(file).await;
        self.write_chapter_segments(file, &found).await?;
        let mut detected = false;
        for kind in SEGMENT_TYPES {
            if found.contains_key(kind) {
                continue;
            }
            match self.detect_type(file, ready, kind).await? {
                Ok(true) => detected = true,
                Ok(false) => {}
                Err(reason) => return self.mark_failure(file, &reason).await,
            }
        }
        let state = if detected || !found.is_empty() {
            "detected"
        } else {
            "not_found"
        };
        self.mark(file, state).await
    }

    /// Chapter spans; any failure reads as "no chapters".
    async fn chapter_segments(&self, file: &SeasonFile) -> chapters::Segments {
        let (Some(tools), Some(path), Some(duration)) =
            (self.tools(), self.input(file).await, file.duration())
        else {
            return chapters::Segments::new();
        };
        chapters::detect(&tools, &path, chapters::round(duration * 1000.0))
            .await
            .unwrap_or_default()
    }

    async fn write_chapter_segments(
        &self,
        file: &SeasonFile,
        found: &chapters::Segments,
    ) -> Result<(), DbError> {
        for (kind, (start, end)) in found {
            self.upsert_segment(file.id(), kind, *start, *end, "chapters", 1.0)
                .await?;
        }
        Ok(())
    }

    async fn detect_type(
        &self,
        file: &SeasonFile,
        ready: &[SeasonFile],
        kind: &str,
    ) -> Result<Result<bool, SegError>, DbError> {
        let target = match self.fingerprint_for(file, kind).await {
            Ok(fp) => fp,
            Err(e) => return Ok(Err(e)),
        };
        let candidates = partners(ready, file, PARTNER_COUNT);
        let min_seconds = if kind == "intro" {
            MIN_INTRO_S
        } else {
            MIN_CREDITS_S
        };
        let min_frames =
            usize::try_from(chapters::round(min_seconds * 1000.0 / target.frame_ms)).unwrap_or(0);
        let mut matches = Vec::new();
        for partner in &candidates {
            let Ok(other) = self.fingerprint_for(partner, kind).await else {
                continue;
            };
            if let Some(m) = correlator::best_match(&target.hashes, &other.hashes, min_frames) {
                #[allow(clippy::cast_precision_loss, reason = "frame indices are small")]
                let at = |frame: usize| {
                    target.window_start_ms + chapters::round(frame as f64 * target.frame_ms)
                };
                matches.push(Span {
                    start_ms: at(m.start_frame),
                    end_ms: at(m.end_frame + 1),
                });
            }
        }
        let Some(result) = consensus(&matches, candidates.len().max(1)) else {
            return Ok(Ok(false));
        };
        let end_ms = self
            .maybe_refine(file, kind, result.start_ms, result.end_ms)
            .await;
        self.upsert_segment(
            file.id(),
            kind,
            result.start_ms,
            end_ms,
            "fingerprint",
            result.confidence,
        )
        .await?;
        Ok(Ok(true))
    }

    /// Credits ends snap to the last black frame, unless that would put the
    /// end at or before the start.
    async fn maybe_refine(&self, file: &SeasonFile, kind: &str, start: i64, end: i64) -> i64 {
        if kind != "credits" {
            return end;
        }
        let (Some(tools), Some(path)) = (self.tools(), self.input(file).await) else {
            return end;
        };
        let refined = boundary::refine_end(&tools, &path, end).await;
        if refined > start { refined } else { end }
    }

    async fn fingerprint_for(&self, file: &SeasonFile, kind: &str) -> Result<FpResult, SegError> {
        let duration = file.duration().ok_or(SegError::Atom("duration_unknown"))?;
        let path = self
            .input(file)
            .await
            .ok_or(SegError::Atom("path_not_resolved"))?;
        let (start_s, length_s) = window(kind, duration);
        let window_start_ms = chapters::round(start_s * 1000.0).max(0);
        if let Some(mut cached) = self.cache.fetch(file.id(), kind).await {
            cached.window_start_ms = window_start_ms;
            return Ok(cached);
        }
        let mut computed = self
            .fingerprinter
            .fingerprint(&path, start_s, length_s)
            .await?;
        self.cache.put(file.id(), kind, &computed).await;
        computed.window_start_ms = window_start_ms;
        Ok(computed)
    }

    /// Inserts or updates the file's segment of `kind`; values
    /// `MediaSegment.changeset/2` rejects are logged and skipped.
    async fn upsert_segment(
        &self,
        file: Uuid,
        kind: &str,
        start_ms: i64,
        end_ms: i64,
        source: &str,
        confidence: f64,
    ) -> Result<(), DbError> {
        let valid = ALL_TYPES.contains(&kind)
            && ALL_SOURCES.contains(&source)
            && start_ms >= 0
            && end_ms > start_ms
            && (0.0..=1.0).contains(&confidence);
        let (Ok(start), Ok(end), true) = (i32::try_from(start_ms), i32::try_from(end_ms), valid)
        else {
            tracing::warn!(file_id = %file, kind, start_ms, end_ms, "Rejected detected segment");
            return Ok(());
        };
        let now = self.now();
        let existing = media_segments::Entity::find()
            .filter(media_segments::Column::MediaFileId.eq(DbUuid(file)))
            .filter(media_segments::Column::Type.eq(kind))
            .one(self.db.conn())
            .await?;
        match existing {
            None => {
                media_segments::ActiveModel {
                    id: Set(DbUuid(Uuid::new_v4())),
                    media_file_id: Set(DbUuid(file)),
                    r#type: Set(kind.to_owned()),
                    start_ms: Set(start),
                    end_ms: Set(end),
                    source: Set(source.to_owned()),
                    confidence: Set(DbFloat(confidence)),
                    inserted_at: Set(now),
                    updated_at: Set(now),
                }
                .insert(self.db.conn())
                .await?;
            }
            Some(row) => {
                let unchanged = row.start_ms == start
                    && row.end_ms == end
                    && row.source == source
                    && (row.confidence.0 - confidence).abs() < f64::EPSILON;
                if !unchanged {
                    let mut am: media_segments::ActiveModel = row.into();
                    am.start_ms = Set(start);
                    am.end_ms = Set(end);
                    am.source = Set(source.to_owned());
                    am.confidence = Set(DbFloat(confidence));
                    am.updated_at = Set(now);
                    am.update(self.db.conn()).await?;
                }
            }
        }
        Ok(())
    }

    /// Sets the state of a still-`pending` row (`mark/2`).
    async fn mark(&self, file: &SeasonFile, state: &str) -> Result<(), DbError> {
        media_files::Entity::update_many()
            .col_expr(
                media_files::Column::SegmentAnalysisState,
                Expr::value(state),
            )
            .col_expr(
                media_files::Column::SegmentsAnalyzedAt,
                Expr::value(self.now()),
            )
            .col_expr(
                media_files::Column::LastSegmentAnalysisError,
                Expr::value(Option::<String>::None),
            )
            .filter(media_files::Column::Id.eq(file.row.id))
            .filter(media_files::Column::SegmentAnalysisState.eq("pending"))
            .exec(self.db.conn())
            .await?;
        Ok(())
    }

    /// Counts a failed attempt, compare-and-set on the attempt count read
    /// (`mark_failure/2`); the third makes the file `failed`.
    async fn mark_failure(&self, file: &SeasonFile, reason: &SegError) -> Result<(), DbError> {
        let attempts = file.row.segment_analysis_attempts + 1;
        let state = if attempts >= MAX_ATTEMPTS {
            "failed"
        } else {
            "pending"
        };
        let text = redact_text(&reason.elixir());
        media_files::Entity::update_many()
            .col_expr(
                media_files::Column::SegmentAnalysisState,
                Expr::value(state),
            )
            .col_expr(
                media_files::Column::SegmentAnalysisAttempts,
                Expr::value(attempts),
            )
            .col_expr(
                media_files::Column::LastSegmentAnalysisError,
                Expr::value(text.clone()),
            )
            .filter(media_files::Column::Id.eq(file.row.id))
            .filter(media_files::Column::SegmentAnalysisState.eq("pending"))
            .filter(
                media_files::Column::SegmentAnalysisAttempts.eq(file.row.segment_analysis_attempts),
            )
            .exec(self.db.conn())
            .await?;
        tracing::warn!(file_id = %file.id(), attempts, reason = %text, "Segment detection failed");
        Ok(())
    }

    /// Deletes the season's detected segments (not `.edl` ones) and returns
    /// its files to `pending`; cached fingerprints stay (`reset_season/2`).
    pub async fn reset_season(&self, item: Uuid, season: i32) -> Result<(), DbError> {
        let ids: Vec<DbUuid> = self
            .season_files(item, season)
            .await?
            .into_iter()
            .map(|f| f.row.id)
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        media_segments::Entity::delete_many()
            .filter(media_segments::Column::MediaFileId.is_in(ids.clone()))
            .filter(media_segments::Column::Source.is_in(DETECTED_SOURCES))
            .exec(self.db.conn())
            .await?;
        media_files::Entity::update_many()
            .col_expr(
                media_files::Column::SegmentAnalysisState,
                Expr::value("pending"),
            )
            .col_expr(media_files::Column::SegmentAnalysisAttempts, Expr::value(0))
            .col_expr(
                media_files::Column::LastSegmentAnalysisError,
                Expr::value(Option::<String>::None),
            )
            .col_expr(
                media_files::Column::SegmentsAnalyzedAt,
                Expr::value(Option::<UtcSeconds>::None),
            )
            .filter(media_files::Column::Id.is_in(ids))
            .exec(self.db.conn())
            .await?;
        Ok(())
    }

    /// Every season of `item` summarised, by season number
    /// (`season_statuses/1`).
    pub async fn season_statuses(
        &self,
        item: Uuid,
    ) -> Result<BTreeMap<i32, SeasonSummary>, DbError> {
        let rows: Vec<(media_files::Model, Option<episodes::Model>)> = media_files::Entity::find()
            .find_also_related(episodes::Entity)
            .filter(episodes::Column::MediaItemId.eq(DbUuid(item)))
            .filter(media_files::Column::TrashedAt.is_null())
            .order_by_asc(episodes::Column::SeasonNumber)
            .order_by_asc(episodes::Column::EpisodeNumber)
            .all(self.db.conn())
            .await?;
        let mut by_season: BTreeMap<i32, Vec<media_files::Model>> = BTreeMap::new();
        for (file, episode) in rows {
            if let Some(e) = episode {
                by_season.entry(e.season_number).or_default().push(file);
            }
        }
        let mut out = BTreeMap::new();
        for (season, files) in by_season {
            out.insert(season, self.summarise(files).await?);
        }
        Ok(out)
    }

    /// One season summarised (`season_status/2`).
    pub async fn season_status(&self, item: Uuid, season: i32) -> Result<SeasonSummary, DbError> {
        let files = self
            .season_files(item, season)
            .await?
            .into_iter()
            .map(|f| f.row)
            .collect();
        self.summarise(files).await
    }

    async fn summarise(&self, files: Vec<media_files::Model>) -> Result<SeasonSummary, DbError> {
        let ids: Vec<DbUuid> = files.iter().map(|f| f.id).collect();
        let segments = if ids.is_empty() {
            Vec::new()
        } else {
            media_segments::Entity::find()
                .filter(media_segments::Column::MediaFileId.is_in(ids))
                .filter(media_segments::Column::Source.is_in(DETECTED_SOURCES))
                .all(self.db.conn())
                .await?
        };
        let with_segments = files
            .iter()
            .filter(|f| segments.iter().any(|s| s.media_file_id == f.id))
            .count();
        let state = if files.is_empty() {
            "pending"
        } else if files.iter().any(|f| f.segment_analysis_state == "failed") {
            "failed"
        } else if with_segments == files.len() {
            "detected"
        } else if with_segments > 0 {
            "partial"
        } else if files
            .iter()
            .all(|f| f.segment_analysis_state == "not_found")
        {
            "not_found"
        } else {
            "pending"
        };
        let mut grouped: BTreeMap<String, Vec<&media_segments::Model>> = BTreeMap::new();
        for s in &segments {
            grouped.entry(s.r#type.clone()).or_default().push(s);
        }
        let summaries = grouped
            .into_iter()
            .map(|(kind, of)| {
                (
                    kind,
                    SegmentSummary {
                        start_ms: median(of.iter().map(|s| i64::from(s.start_ms)).collect()),
                        end_ms: median(of.iter().map(|s| i64::from(s.end_ms)).collect()),
                        files: of.len(),
                    },
                )
            })
            .collect();
        let mut sources: Vec<String> = segments.iter().map(|s| s.source.clone()).collect();
        sources.sort();
        sources.dedup();
        Ok(SeasonSummary {
            state,
            files: files.len(),
            segments: summaries,
            sources,
        })
    }
}

/// `Mydia.Jobs.SegmentDetection`.
pub struct SegmentDetectionWorker {
    detector: SegmentDetector,
}

impl SegmentDetectionWorker {
    #[must_use]
    pub fn new(detector: SegmentDetector) -> Self {
        Self { detector }
    }
}

#[mydia_jobs::async_trait]
impl Worker for SegmentDetectionWorker {
    fn def(&self) -> &WorkerDef {
        &SEGMENT_DETECTION
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let item = job
            .arg("media_item_id")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok());
        let season = job
            .arg("season_number")
            .and_then(serde_json::Value::as_i64)
            .and_then(|n| i32::try_from(n).ok());
        let (Some(item), Some(season)) = (item, season) else {
            return Outcome::Error(format!("invalid args: {}", job.args));
        };
        self.detector.analyze_season(item, season).await.into()
    }
}

/// `Mydia.Jobs.SegmentDetectionScheduler`.
pub struct SegmentDetectionScheduler {
    detector: SegmentDetector,
    jobs: Jobs,
}

impl SegmentDetectionScheduler {
    #[must_use]
    pub fn new(detector: SegmentDetector, jobs: Jobs) -> Self {
        Self { detector, jobs }
    }
}

#[mydia_jobs::async_trait]
impl Worker for SegmentDetectionScheduler {
    fn def(&self) -> &WorkerDef {
        &SEGMENT_DETECTION_SCHEDULER
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        self.detector.schedule(&self.jobs).await.map(|_| ()).into()
    }
}

pub(crate) fn workers(state: &AppState) -> Vec<Arc<dyn Worker>> {
    if !crate::player_switch::enabled() {
        return Vec::new();
    }
    let detector = SegmentDetector::from_state(state);
    let mut all: Vec<Arc<dyn Worker>> =
        vec![Arc::new(SegmentDetectionWorker::new(detector.clone()))];
    if let Some(jobs) = state.services.get::<Jobs>() {
        all.push(Arc::new(SegmentDetectionScheduler::new(
            detector,
            (*jobs).clone(),
        )));
    }
    all
}

pub(crate) fn cron() -> Vec<CronEntry> {
    if !crate::player_switch::enabled() {
        return Vec::new();
    }
    vec![CronEntry::new("*/5 * * * *", SEGMENT_DETECTION_SCHEDULER)]
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::Path;

    use super::*;

    #[test]
    fn cron_runs_the_scheduler_every_five_minutes() {
        let entries = cron();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].expr, "*/5 * * * *");
        assert_eq!(
            entries[0].worker.name,
            "Mydia.Jobs.SegmentDetectionScheduler"
        );
        assert_eq!(SEGMENT_DETECTION_SCHEDULER.queue, SEGMENTS_QUEUE);
        assert_eq!(SEGMENTS_QUEUE, "segments");
        assert_eq!(SEGMENT_DETECTION_SCHEDULER.max_attempts, 1);
        assert_eq!(SEGMENT_DETECTION.queue, SEGMENTS_QUEUE);
        assert_eq!(SEGMENT_DETECTION.max_attempts, 3);
    }

    #[test]
    fn cron_is_empty_when_the_player_is_disabled() {
        crate::player_switch::set_for_test(false);
        assert!(cron().is_empty());
        crate::player_switch::set_for_test(true);
        assert_eq!(cron().len(), 1);
    }

    #[test]
    fn tools_source_resolves_auto_per_call_and_fixed_directly() {
        let calls = Cell::new(0_u32);
        let auto = || {
            calls.set(calls.get() + 1);
            Some(Tools::new(
                PathBuf::from("/tools/ffmpeg"),
                PathBuf::from("/tools/ffprobe"),
            ))
        };

        assert!(
            ToolsSource::Fixed(None).resolve_with(auto).is_none(),
            "with_tools(None) forces no tools"
        );
        assert_eq!(calls.get(), 0, "fixed tools do not consult the environment");

        let fixed = Tools::new(PathBuf::from("/x/ffmpeg"), PathBuf::from("/x/ffprobe"));
        let resolved = ToolsSource::Fixed(Some(fixed))
            .resolve_with(auto)
            .expect("fixed tools");
        assert_eq!(
            resolved.path(mydia_media::Tool::Ffmpeg),
            Path::new("/x/ffmpeg")
        );
        assert_eq!(calls.get(), 0);

        let source = ToolsSource::Auto;
        assert!(source.resolve_with(auto).is_some());
        assert!(source.resolve_with(auto).is_some());
        assert_eq!(calls.get(), 2, "auto resolves on every analysis");
    }

    #[test]
    fn tool_errors_redact_presigned_urls() {
        let err = SegError::from_media("ffmpeg")(MediaError::Failed {
            stderr_tail: vec![
                "[https @ 0x1] Error opening input https://h/b/k.mkv?X-Amz-Signature=s".into(),
            ],
        });
        assert_eq!(
            err.elixir(),
            r#"{:ffmpeg_error, "[https @ 0x1] Error opening input https://h/b/k.mkv"}"#
        );
        let err = SegError::from_media("ffprobe")(MediaError::Failed {
            stderr_tail: vec!["open 'http://h:9000/b/k.mkv?X-Amz-Credential=a&b=c' failed".into()],
        });
        assert_eq!(
            err.elixir(),
            r#"{:ffprobe_error, "open 'http://h:9000/b/k.mkv' failed"}"#
        );
    }
}

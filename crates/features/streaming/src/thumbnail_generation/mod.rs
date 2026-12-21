//! `Mydia.Jobs.ThumbnailGeneration`: covers, trickplay sprite sheets with
//! their `WebVTT` cue files, and hover previews for media files, written to
//! the generated-media store and recorded on the file row
//! (`cover_blob`, `sprite_blob`, `vtt_blob`, `preview_blob`, `generated_at`)
//! through the library's service API. The thumbnail routes serve the sprite
//! and cue files.
//!
//! Nothing in Elixir enqueues it but its own `enqueue_*` functions (called
//! from tests only); the same helpers are here. Progress is published on the
//! event bus (`streaming.thumbnail_generation_*`, internal: no Elixir
//! subscriber today), and [`cancel_all`] cancels its pending jobs.

pub mod cover;
pub mod preview;
pub mod sprite;
pub mod store;
pub mod tools;

use mydia_events::{Audience, Event, EventBus};
use mydia_http::AppState;
use mydia_jobs::{Inserted, Job, JobState, Jobs, JobsError, Outcome, Worker, WorkerDef};
use mydia_library::storage::{StorageErrorKind, redact_text};
use mydia_library::{GeneratedMediaUpdate, Library, LibraryError, PlayableFile};
use mydia_media::Tools;
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use self::store::Store;
use self::tools::GenError;

/// `use Oban.Worker, queue: :media, max_attempts: 5, priority: 2`.
pub const THUMBNAIL_GENERATION: WorkerDef = WorkerDef::new("Mydia.Jobs.ThumbnailGeneration")
    .queue("media")
    .max_attempts(5)
    .priority(2);

/// Seconds before retry `n` (`@backoff_schedule`, last value repeated).
const BACKOFF: [u64; 5] = [30, 120, 300, 900, 1800];

/// Files generated per batch in `library` and `missing` modes
/// (`@default_batch_size`).
const BATCH_SIZE: usize = 10;

/// A job started (`{:thumbnail_generation, %{event: :started, total: total,
/// completed: completed}}`). Internal: no Elixir subscriber today.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThumbnailGenerationStarted {
    pub total: u64,
    pub completed: u64,
}

impl Event for ThumbnailGenerationStarted {
    const TOPIC: &'static str = "streaming.thumbnail_generation_started";

    fn audience(&self) -> Audience {
        Audience::Nobody
    }
}

/// One file of a batch finished (`{:thumbnail_generation, %{event: :progress,
/// total: total, completed: completed, current: index}}`); `current` is the
/// file's 1-based position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThumbnailGenerationProgress {
    pub total: u64,
    pub completed: u64,
    pub current: u64,
}

impl Event for ThumbnailGenerationProgress {
    const TOPIC: &'static str = "streaming.thumbnail_generation_progress";

    fn audience(&self) -> Audience {
        Audience::Nobody
    }
}

/// A job completed (`{:thumbnail_generation, %{event: :completed, total:
/// total, completed: completed, failed: failed}}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThumbnailGenerationCompleted {
    pub total: u64,
    pub completed: u64,
    pub failed: u64,
}

impl Event for ThumbnailGenerationCompleted {
    const TOPIC: &'static str = "streaming.thumbnail_generation_completed";

    fn audience(&self) -> Audience {
        Audience::Nobody
    }
}

/// [`cancel_all`] cancelled jobs (`{:thumbnail_generation, %{event:
/// :cancelled, count: count}}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThumbnailGenerationCancelled {
    pub count: u64,
}

impl Event for ThumbnailGenerationCancelled {
    const TOPIC: &'static str = "streaming.thumbnail_generation_cancelled";

    fn audience(&self) -> Audience {
        Audience::Nobody
    }
}

/// What to generate besides the cover.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Extras {
    pub sprites: bool,
    pub previews: bool,
}

/// Enqueues one file (`enqueue_file/2`).
pub async fn enqueue_file(jobs: &Jobs, file: Uuid, extras: Extras) -> Result<Inserted, JobsError> {
    jobs.insert(THUMBNAIL_GENERATION.new_job(json!({
        "mode": "single",
        "media_file_id": file.to_string(),
        "include_sprites": extras.sprites,
        "include_previews": extras.previews,
    })))
    .await
}

/// Enqueues a batch of files (`enqueue_batch/2`).
pub async fn enqueue_batch(
    jobs: &Jobs,
    files: &[Uuid],
    extras: Extras,
) -> Result<Inserted, JobsError> {
    let ids: Vec<String> = files.iter().map(Uuid::to_string).collect();
    jobs.insert(THUMBNAIL_GENERATION.new_job(json!({
        "mode": "batch",
        "media_file_ids": ids,
        "include_sprites": extras.sprites,
        "include_previews": extras.previews,
    })))
    .await
}

/// Enqueues every non-extra file of a library, only those without a cover
/// unless `regenerate` (`enqueue_library/2`).
pub async fn enqueue_library(
    jobs: &Jobs,
    library_path: Uuid,
    extras: Extras,
    regenerate: bool,
) -> Result<Inserted, JobsError> {
    jobs.insert(THUMBNAIL_GENERATION.new_job(json!({
        "mode": "library",
        "library_path_id": library_path.to_string(),
        "include_sprites": extras.sprites,
        "include_previews": extras.previews,
        "regenerate": regenerate,
    })))
    .await
}

/// Enqueues every non-extra file without a cover, of libraries of
/// `library_type` when given (`enqueue_missing/1`).
pub async fn enqueue_missing(
    jobs: &Jobs,
    extras: Extras,
    library_type: Option<&str>,
) -> Result<Inserted, JobsError> {
    let mut args = json!({
        "mode": "missing",
        "include_sprites": extras.sprites,
        "include_previews": extras.previews,
    });
    if let (Some(t), Some(map)) = (library_type, args.as_object_mut()) {
        map.insert("library_type".to_owned(), Value::from(t));
    }
    jobs.insert(THUMBNAIL_GENERATION.new_job(args)).await
}

/// Cancels every pending thumbnail generation job (`cancel_all/0`): jobs of
/// this worker in `available`, `scheduled` or `retryable` become `cancelled`,
/// `cancelled_at` is stamped, the count is broadcast and returned. Running
/// (`executing`) jobs are left alone, as in Elixir.
pub async fn cancel_all(jobs: &Jobs, events: &EventBus) -> Result<u64, JobsError> {
    let count = jobs
        .cancel_matching(
            THUMBNAIL_GENERATION.name,
            &[
                JobState::Available,
                JobState::Scheduled,
                JobState::Retryable,
            ],
        )
        .await?;
    events.publish(ThumbnailGenerationCancelled { count });
    Ok(count)
}

/// The parsed job arguments (`ThumbnailGeneration.Args.parse/1`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Single(String),
    Batch(Vec<String>),
    Library {
        library_path: String,
        regenerate: bool,
    },
    Missing {
        library_type: Option<String>,
    },
}

fn parse(args: &Value) -> Option<(Mode, Extras)> {
    let flag = |key: &str| args.get(key).and_then(Value::as_bool).unwrap_or(false);
    let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::to_owned);
    let extras = Extras {
        sprites: flag("include_sprites"),
        previews: flag("include_previews"),
    };
    let mode = match args.get("mode").and_then(Value::as_str)? {
        "single" => Mode::Single(text("media_file_id")?),
        "batch" => Mode::Batch(
            args.get("media_file_ids")?
                .as_array()?
                .iter()
                .map(|v| v.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()?,
        ),
        "library" => Mode::Library {
            library_path: text("library_path_id")?,
            regenerate: flag("regenerate"),
        },
        "missing" => Mode::Missing {
            library_type: text("library_type"),
        },
        _ => return None,
    };
    Some((mode, extras))
}

/// The worker. Built from the finished `AppState`; the library service and
/// the ffmpeg tools are resolved per job.
pub struct ThumbnailGeneration {
    state: AppState,
}

impl ThumbnailGeneration {
    pub fn new(state: AppState) -> Self {
        ThumbnailGeneration { state }
    }
}

#[mydia_jobs::async_trait]
impl Worker for ThumbnailGeneration {
    fn def(&self) -> &WorkerDef {
        &THUMBNAIL_GENERATION
    }

    async fn perform(&self, job: &Job) -> Outcome {
        // `perform/1` has no clause for other arguments: Elixir raises a
        // `FunctionClauseError`, which Oban records (without a stack trace
        // here).
        let Some((mode, extras)) = parse(&job.args) else {
            return Outcome::Exception {
                kind: "FunctionClauseError",
                message: "no function clause matching in Mydia.Jobs.ThumbnailGeneration.perform/1"
                    .to_owned(),
            };
        };
        let generator = Generator {
            library: Library::from_state(&self.state),
            tools: Tools::from_env().ok(),
            extras,
            events: self.state.events.clone(),
        };
        match mode {
            Mode::Single(id) => {
                generator.events.publish(ThumbnailGenerationStarted {
                    total: 1,
                    completed: 0,
                });
                match generator.file(&id).await {
                    Ok(()) => {
                        generator.events.publish(ThumbnailGenerationCompleted {
                            total: 1,
                            completed: 1,
                            failed: 0,
                        });
                        Outcome::Ok
                    }
                    Err(err) => {
                        generator.events.publish(ThumbnailGenerationCompleted {
                            total: 1,
                            completed: 0,
                            failed: 1,
                        });
                        Outcome::ErrorTerm(err.elixir())
                    }
                }
            }
            Mode::Batch(ids) => {
                generator.batch(&ids).await;
                Outcome::Ok
            }
            Mode::Library {
                library_path,
                regenerate,
            } => {
                let Ok(library_path) = Uuid::parse_str(&library_path) else {
                    // Ecto's cast of the id raises in Elixir.
                    return Outcome::Error(format!("invalid library_path_id {library_path:?}"));
                };
                match generator
                    .library
                    .generation_files_in_library(library_path, regenerate)
                    .await
                {
                    Ok(ids) => {
                        let ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
                        generator.library_files(&ids).await;
                        Outcome::Ok
                    }
                    Err(err) => Outcome::Error(err.to_string()),
                }
            }
            Mode::Missing { library_type } => {
                match generator
                    .library
                    .generation_files_missing_cover(library_type.as_deref())
                    .await
                {
                    Ok(ids) => {
                        let ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
                        generator.library_files(&ids).await;
                        Outcome::Ok
                    }
                    Err(err) => Outcome::Error(err.to_string()),
                }
            }
        }
    }

    fn backoff(&self, job: &Job) -> u64 {
        let index = usize::try_from(job.attempt.saturating_sub(1))
            .unwrap_or(0)
            .min(BACKOFF.len() - 1);
        BACKOFF[index]
    }
}

struct Generator {
    library: Library,
    tools: Option<Tools>,
    extras: Extras,
    events: EventBus,
}

impl Generator {
    /// `process_batch/2`: the whole list in one pass, publishing a progress
    /// event for each success and a completed event at the end.
    async fn batch(&self, ids: &[String]) {
        let total = u64::try_from(ids.len()).unwrap_or(u64::MAX);
        self.events.publish(ThumbnailGenerationStarted {
            total,
            completed: 0,
        });
        let mut completed = 0;
        let mut failed = 0;
        for (index, id) in ids.iter().enumerate() {
            match self.file(id).await {
                Ok(()) => {
                    completed += 1;
                    self.events.publish(ThumbnailGenerationProgress {
                        total,
                        completed,
                        current: u64::try_from(index + 1).unwrap_or(u64::MAX),
                    });
                }
                Err(err) => {
                    Self::log_failure(id, &err);
                    failed += 1;
                }
            }
        }
        self.events.publish(ThumbnailGenerationCompleted {
            total,
            completed,
            failed,
        });
    }

    /// `process_library/3` / `process_missing/2`: no files is a bare
    /// completion with zero counts; otherwise `process_in_batches/2`.
    async fn library_files(&self, ids: &[String]) {
        if ids.is_empty() {
            self.events.publish(ThumbnailGenerationCompleted {
                total: 0,
                completed: 0,
                failed: 0,
            });
            return;
        }
        let total = u64::try_from(ids.len()).unwrap_or(u64::MAX);
        self.events.publish(ThumbnailGenerationStarted {
            total,
            completed: 0,
        });
        let mut completed: u64 = 0;
        let mut failed: u64 = 0;
        for (batch_index, batch) in ids.chunks(BATCH_SIZE).enumerate() {
            let batch_start = batch_index * BATCH_SIZE;
            for (offset, id) in batch.iter().enumerate() {
                match self.file(id).await {
                    Ok(()) => {
                        completed += 1;
                        self.events.publish(ThumbnailGenerationProgress {
                            total,
                            completed,
                            current: u64::try_from(batch_start + offset + 1).unwrap_or(u64::MAX),
                        });
                    }
                    Err(err) => {
                        Self::log_failure(id, &err);
                        failed += 1;
                    }
                }
            }
        }
        self.events.publish(ThumbnailGenerationCompleted {
            total,
            completed,
            failed,
        });
    }

    fn log_failure(id: &str, err: &GenError) {
        tracing::warn!(
            "Failed to generate thumbnail for {id}: {}",
            redact_text(&err.to_string())
        );
    }

    /// `generate_for_file/2`: the cover (a failure fails the file), then the
    /// sprite sheet and preview when asked (a failure is logged and the file
    /// keeps its cover), then the row update.
    async fn file(&self, id: &str) -> Result<(), GenError> {
        let id = Uuid::parse_str(id).map_err(|_| GenError::FileNotFound)?;
        let file = self
            .library
            .generation_file(id)
            .await
            .map_err(library_error)?
            .ok_or(GenError::FileNotFound)?;
        let Some(tools) = &self.tools else {
            return Err(GenError::FfmpegNotFound);
        };
        let input = self.input_for(&file).await?;
        let store = Store::new(self.library.generated_base());
        let mut update = GeneratedMediaUpdate {
            cover_blob: cover::generate(tools, &store, &input).await?,
            ..GeneratedMediaUpdate::default()
        };
        if self.extras.sprites {
            match sprite::generate(tools, &store, &input).await {
                Ok(s) => update.sprite = Some((s.sprite_checksum, s.vtt_checksum)),
                Err(err) => tracing::warn!(
                    "Failed to generate sprites for {id}: {}",
                    redact_text(&err.to_string())
                ),
            }
        }
        if self.extras.previews {
            match preview::generate(tools, &store, &input).await {
                Ok(checksum) => update.preview_blob = Some(checksum),
                Err(err) => tracing::warn!(
                    "Failed to generate preview for {id}: {}",
                    redact_text(&err.to_string())
                ),
            }
        }
        self.library
            .record_generated_media(id, &update)
            .await
            .map_err(library_error)
    }

    /// `Mydia.Storage.media_input/1`: the local path when it exists, or a
    /// presigned GET URL for an S3-backed file (`Source::input/1`).
    async fn input_for(&self, file: &PlayableFile) -> Result<String, GenError> {
        let source = self.library.file_source(file).await.map_err(|error| {
            if error.is_not_found()
                && error.message.starts_with("media file ")
                && error.message.ends_with("has no resolvable location")
            {
                GenError::NoLocation
            } else {
                GenError::Storage {
                    kind: storage_kind(error.kind),
                    message: redact_text(&error.message),
                }
            }
        })?;
        source.input().await.map_err(|error| {
            if error.is_not_found() {
                GenError::FileNotFound
            } else {
                GenError::Storage {
                    kind: storage_kind(error.kind),
                    message: redact_text(&error.message),
                }
            }
        })
    }
}

fn storage_kind(kind: StorageErrorKind) -> &'static str {
    match kind {
        StorageErrorKind::NotFound => "not_found",
        StorageErrorKind::Forbidden => "forbidden",
        StorageErrorKind::Unreachable => "unreachable",
        StorageErrorKind::Provider => "provider",
        StorageErrorKind::Misconfigured => "misconfigured",
        StorageErrorKind::Exists => "exists",
    }
}

fn library_error(err: LibraryError) -> GenError {
    match err {
        LibraryError::NotFound => GenError::FileNotFound,
        other => GenError::Library(redact_text(&other.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_each_mode() {
        let (mode, extras) = parse(&json!({"mode": "single", "media_file_id": "a"}))
            .unwrap_or((Mode::Missing { library_type: None }, Extras::default()));
        assert_eq!(mode, Mode::Single("a".to_owned()));
        assert_eq!(extras, Extras::default());
        let (mode, extras) = parse(&json!({
            "mode": "library", "library_path_id": "l", "regenerate": true,
            "include_sprites": true,
        }))
        .unwrap_or((Mode::Missing { library_type: None }, Extras::default()));
        assert_eq!(
            mode,
            Mode::Library {
                library_path: "l".to_owned(),
                regenerate: true
            }
        );
        assert!(extras.sprites && !extras.previews);
        assert!(parse(&json!({"mode": "single"})).is_none());
        assert!(parse(&json!({"mode": "other"})).is_none());
        assert_eq!(
            parse(&json!({"mode": "batch", "media_file_ids": ["x", "y"]})).map(|m| m.0),
            Some(Mode::Batch(vec!["x".to_owned(), "y".to_owned()]))
        );
    }
}

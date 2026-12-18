//! `Mydia.Jobs.SubtitleSearch` and `Mydia.Jobs.SubtitleResync`.

use std::sync::Arc;

use mydia_config::SettingKind;
use mydia_http::AppState;
use mydia_jobs::{Job, JobState, Outcome, Unique, UniqueField, UniqueStates, Worker, WorkerDef};
use mydia_library::Library;
use uuid::Uuid;

use crate::Subtitles;
use crate::resync::Outcome as ResyncOutcome;
use crate::search::SubtitleSearch;

/// `use Oban.Worker, queue: :search, max_attempts: 3, unique: [period: 60, fields: [:args]]`.
pub const SUBTITLE_SEARCH: WorkerDef = WorkerDef::new("Mydia.Jobs.SubtitleSearch")
    .queue("search")
    .max_attempts(3)
    .unique(Unique::new().period(60).fields(&[UniqueField::Args]))
    .not_enqueued("its only Elixir trigger, the media page's fetch season subtitles action, has no REST route or SPA control");

/// `use Oban.Worker, queue: :subsync, max_attempts: 3, unique: [period: 300,
/// fields: [:worker, :args], states: [:suspended, :available, :scheduled,
/// :executing, :retryable]]`.
pub const SUBTITLE_RESYNC: WorkerDef = WorkerDef::new("Mydia.Jobs.SubtitleResync")
    .queue("subsync")
    .max_attempts(3)
    .unique(
        Unique::new()
            .period(300)
            .fields(&[UniqueField::Worker, UniqueField::Args])
            .states(UniqueStates::List(&[
                JobState::Suspended,
                JobState::Available,
                JobState::Scheduled,
                JobState::Executing,
                JobState::Retryable,
            ])),
    );

/// Fills in missing subtitle languages for every file in one season.
pub struct SubtitleSearchWorker {
    state: AppState,
}

impl SubtitleSearchWorker {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

#[mydia_jobs::async_trait]
impl Worker for SubtitleSearchWorker {
    fn def(&self) -> &WorkerDef {
        &SUBTITLE_SEARCH
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let mode = job.args.get("mode").and_then(|v| v.as_str());
        if mode != Some("season") {
            return Outcome::Error(format!("unsupported SubtitleSearch mode: {mode:?}"));
        }
        let Some(media_item_id) = job
            .args
            .get("media_item_id")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Outcome::Error("missing or invalid media_item_id".to_owned());
        };
        let Some(season_number) = job
            .args
            .get("season_number")
            .and_then(serde_json::Value::as_i64)
            .and_then(|n| i32::try_from(n).ok())
        else {
            return Outcome::Error("missing or invalid season_number".to_owned());
        };

        let wanted = wanted_languages(&self.state.config.current());
        match SubtitleSearch::from_state(&self.state)
            .search_season(media_item_id, season_number, &wanted)
            .await
        {
            Ok(()) => Outcome::Ok,
            Err(err) => Outcome::Error(err.to_string()),
        }
    }
}

fn wanted_languages(config: &mydia_config::Config) -> Vec<String> {
    let resolved = config.resolve(
        "downloads.subtitle_language",
        &SettingKind::List,
        &["DOWNLOAD_SUBTITLE_LANGUAGE", "SUBTITLE_LANGUAGE"],
    );
    match resolved.value {
        Some(serde_json::Value::Array(items)) => items
            .into_iter()
            .filter_map(|v| {
                v.as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .collect(),
        _ => vec!["en".to_owned()],
    }
}

/// Computes and stores the timing offset for one subtitle track.
pub struct SubtitleResyncWorker {
    state: AppState,
}

impl SubtitleResyncWorker {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

#[mydia_jobs::async_trait]
impl Worker for SubtitleResyncWorker {
    fn def(&self) -> &WorkerDef {
        &SUBTITLE_RESYNC
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let Some(raw_id) = job.args.get("media_file_id").and_then(|v| v.as_str()) else {
            return Outcome::Error("missing media_file_id".to_owned());
        };
        let Some(track_ref) = job.args.get("track_ref").and_then(|v| v.as_str()) else {
            return Outcome::Error("missing track_ref".to_owned());
        };
        let Ok(media_file_id) = Uuid::parse_str(raw_id) else {
            // Malformed UUID is a no-op success, as Elixir's Ecto.UUID.cast.
            return Outcome::Ok;
        };

        let library = Library::from_state(&self.state);
        let subject = match library.subtitle_subject(media_file_id).await {
            Ok(Some(subject)) => subject,
            Ok(None) => return Outcome::Ok,
            Err(err) => return Outcome::Error(err.to_string()),
        };

        match Subtitles::from_state(&self.state)
            .resync(&subject.file, track_ref)
            .await
        {
            ResyncOutcome::Stored(offset_ms) => {
                tracing::info!(%media_file_id, track_ref, offset_ms, "Subtitle re-sync stored an offset");
            }
            ResyncOutcome::Skipped(skip) => {
                tracing::debug!(%media_file_id, track_ref, reason = skip.as_str(), "Subtitle re-sync declined");
            }
            ResyncOutcome::Failed(reason) => {
                tracing::warn!(%media_file_id, track_ref, %reason, "Subtitle re-sync failed");
            }
        }
        Outcome::Ok
    }
}

pub(crate) fn workers(state: &AppState) -> Vec<Arc<dyn Worker>> {
    vec![
        Arc::new(SubtitleSearchWorker::new(state.clone())),
        Arc::new(SubtitleResyncWorker::new(state.clone())),
    ]
}

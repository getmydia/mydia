//! `Mydia.Subtitles.Resync`: a track's timing offset computed by aligning
//! its cues against speech detected in the file's audio (`mydia_subsync`:
//! `ilass` and `webrtc-vad`). Nothing rewrites a subtitle file; the offset
//! is stored and applied at delivery.
//!
//! `Mydia.Jobs.SubtitleResync` (the `subsync` queue, concurrency 1) runs on
//! the jobs kernel; [`Subtitles::resync`] is its body.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use mydia_db::types::{DbFloat, DbUuid, UtcSeconds};
use mydia_library::PlayableFile;
use mydia_media::{MediaError, Tool, Tools};
use regex::Regex;
use sea_orm::sea_query::OnConflict;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set};
use uuid::Uuid;

use crate::Subtitles;
use crate::delivery::without_urls;
use crate::entities::subtitle_track_settings as settings;
use crate::error::SubtitlesError;
use crate::format::Fmt;

/// Below this a residual is noise (`@min_offset_ms`).
pub const MIN_OFFSET_MS: i64 = 150;
/// `@max_offset_ms`.
pub const MAX_OFFSET_MS: i64 = 600_000;
/// Normalized score threshold (`@min_confidence`).
pub const MIN_CONFIDENCE: f64 = 0.5;
/// `@min_cues`.
pub const MIN_CUES: usize = 200;
const DURATION_MARGIN_MS: i64 = 600_000;
const MAX_CUE_MS_WITHOUT_DURATION: i64 = 21_600_000;
/// Decoding a feature film's audio is slow; the job had no timeout.
const DECODE_TIMEOUT: Duration = Duration::from_hours(1);

/// Why an attempt declined to store an offset (`{:skip, reason}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    NoCues,
    TooFewCues,
    LowConfidence,
    AlreadySynced,
    Implausible,
    NoAudio,
}

impl Skip {
    pub fn as_str(self) -> &'static str {
        match self {
            Skip::NoCues => "no_cues",
            Skip::TooFewCues => "too_few_cues",
            Skip::LowConfidence => "low_confidence",
            Skip::AlreadySynced => "already_synced",
            Skip::Implausible => "implausible",
            Skip::NoAudio => "no_audio",
        }
    }
}

/// What a resync did (`Resync.run/2`'s result).
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The absolute offset stored.
    Stored(i64),
    Skipped(Skip),
    Failed(String),
}

impl Outcome {
    /// The `resync_state` recorded for it.
    pub fn state(&self) -> &'static str {
        match self {
            Outcome::Stored(_) => "ok",
            Outcome::Skipped(skip) => skip.as_str(),
            Outcome::Failed(_) => "failed",
        }
    }
}

/// `Resync.decide/4`: the gates, and the absolute offset (`existing_ms +
/// residual_ms`, since delivery already applies the stored offset).
#[expect(clippy::cast_precision_loss, reason = "cue counts are small")]
pub fn decide(
    residual_ms: i64,
    existing_ms: i64,
    score: f64,
    span_count: usize,
) -> Result<i64, Skip> {
    if span_count == 0 {
        return Err(Skip::NoCues);
    }
    let absolute = existing_ms + residual_ms;
    if span_count < MIN_CUES {
        Err(Skip::TooFewCues)
    } else if score / (span_count as f64) < MIN_CONFIDENCE {
        Err(Skip::LowConfidence)
    } else if residual_ms.abs() < MIN_OFFSET_MS {
        Err(Skip::AlreadySynced)
    } else if absolute.abs() > MAX_OFFSET_MS {
        Err(Skip::Implausible)
    } else {
        Ok(absolute)
    }
}

#[expect(clippy::expect_used, reason = "static pattern, exercised by the tests")]
static CUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(\d{1,2}:)?(\d{2}):(\d{2})[,.](\d{3})\s*-->\s*(\d{1,2}:)?(\d{2}):(\d{2})[,.](\d{3})",
    )
    .expect("static pattern")
});

/// `Resync.cue_spans/2` for SRT/VTT: timing lines only.
pub fn cue_spans(content: &str) -> Vec<(i64, i64)> {
    let ms = |c: &regex::Captures<'_>, h: usize| {
        let n = |i: usize| {
            c.get(i).map_or(0, |m| {
                m.as_str().trim_end_matches(':').parse::<i64>().unwrap_or(0)
            })
        };
        n(h) * 3_600_000 + n(h + 1) * 60_000 + n(h + 2) * 1000 + n(h + 3)
    };
    CUE.captures_iter(content)
        .map(|c| (ms(&c, 1), ms(&c, 5)))
        .collect()
}

/// `Resync.drop_out_of_range_cues/2`: cues past the file's duration plus
/// ten minutes (six hours without a duration) are dropped before alignment.
#[expect(clippy::cast_possible_truncation, reason = "durations are hours")]
pub fn drop_out_of_range(cues: Vec<(i64, i64)>, duration_s: Option<f64>) -> Vec<(i64, i64)> {
    let bound = match duration_s {
        Some(d) if d > 0.0 => (d * 1000.0).round() as i64 + DURATION_MARGIN_MS,
        _ => MAX_CUE_MS_WITHOUT_DURATION,
    };
    cues.into_iter()
        .filter(|(start, end)| *start >= 0 && *start <= bound && *end <= bound)
        .collect()
}

fn tmp_path(file: Uuid, track_ref: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let safe: String = track_ref
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    std::env::temp_dir().join(format!(
        "mydia_resync_{file}_{safe}_{}_{n}.pcm",
        std::process::id()
    ))
}

struct Removed(PathBuf);

impl Drop for Removed {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Subtitles {
    /// `Resync.run/2`: one attempt, recorded on the track's settings row.
    pub async fn resync(&self, file: &PlayableFile, track_ref: &str) -> Outcome {
        let (outcome, score) = self.attempt(file, track_ref).await;
        if let Err(error) = self
            .record_resync(file.id, track_ref, outcome.state(), score)
            .await
        {
            tracing::warn!(%error, "failed to record a subtitle re-sync");
        }
        outcome
    }

    async fn attempt(&self, file: &PlayableFile, track_ref: &str) -> (Outcome, Option<f64>) {
        let pcm = Removed(tmp_path(file.id, track_ref));
        let Ok((input, _, _)) = self.media_input(file).await else {
            tracing::warn!(file_id = %file.id, "Subtitle re-sync could not read input: unresolved path");
            return (Outcome::Skipped(Skip::NoAudio), None);
        };
        let Ok(tools) = Tools::from_env() else {
            return (Outcome::Failed(":ffmpeg_not_found".into()), None);
        };
        let args: Vec<OsString> = ["-v", "error", "-y", "-i"]
            .iter()
            .map(OsString::from)
            .chain([OsString::from(input)])
            .chain(
                ["-vn", "-ac", "1", "-ar", "8000", "-f", "s16le"]
                    .iter()
                    .map(OsString::from),
            )
            .chain([pcm.0.clone().into_os_string()])
            .collect();
        match tools.run(Tool::Ffmpeg, &args, DECODE_TIMEOUT).await {
            Ok(_) => {}
            Err(MediaError::ToolMissing(_)) => {
                return (Outcome::Failed(":ffmpeg_not_found".into()), None);
            }
            Err(error) => {
                let error = without_urls(error);
                tracing::warn!(%error, file_id = %file.id, "Subtitle re-sync could not read input");
                return (Outcome::Skipped(Skip::NoAudio), None);
            }
        }
        let pcm_path = pcm.0.to_string_lossy().into_owned();
        let reference = match tokio::task::spawn_blocking(move || {
            mydia_subsync::vad::voice_spans_from_pcm(&pcm_path)
        })
        .await
        {
            Ok(Ok(spans)) => spans,
            Ok(Err(error)) => {
                tracing::warn!(error, "Subtitle re-sync could not read input");
                return (Outcome::Skipped(Skip::NoAudio), None);
            }
            Err(error) => return (Outcome::Failed(error.to_string()), None),
        };
        let cues = match self.deliver(file, track_ref, Fmt::Srt).await {
            Ok(content) => drop_out_of_range(cue_spans(&content), file.duration),
            Err(error) => {
                tracing::warn!(%error, track_ref, "Subtitle re-sync could not read input");
                return (Outcome::Skipped(Skip::NoCues), None);
            }
        };
        if cues.is_empty() {
            return (Outcome::Skipped(Skip::NoCues), None);
        }
        let count = cues.len();
        let (residual, score) = match tokio::task::spawn_blocking(move || {
            mydia_subsync::align::align_spans(&reference, &cues)
        })
        .await
        {
            Ok(aligned) => aligned,
            Err(error) => return (Outcome::Failed(error.to_string()), None),
        };
        #[expect(clippy::cast_precision_loss, reason = "cue counts are small")]
        let normalized = Some(score / count as f64);
        let existing = match self.offsets(file.id).await {
            Ok(rows) => rows
                .into_iter()
                .find(|(r, _)| r == track_ref)
                .map_or(0, |(_, o)| i64::from(o)),
            Err(error) => return (Outcome::Failed(error.to_string()), normalized),
        };
        match decide(residual, existing, score, count) {
            Ok(absolute) => {
                let offset = i32::try_from(absolute).unwrap_or(0);
                match self.set_offset(file.id, track_ref, offset).await {
                    Ok(_) => (Outcome::Stored(absolute), normalized),
                    Err(error) => (Outcome::Failed(error.to_string()), normalized),
                }
            }
            Err(skip) => (Outcome::Skipped(skip), normalized),
        }
    }

    /// `TrackSettings.record_resync/4`: the state, score and time on the
    /// track's settings row (created with a zero offset when missing).
    pub async fn record_resync(
        &self,
        file_id: Uuid,
        track_ref: &str,
        state: &str,
        score: Option<f64>,
    ) -> Result<(), SubtitlesError> {
        let now = UtcSeconds::new(self.clock.now());
        let existing = settings::Entity::find()
            .filter(settings::Column::MediaFileId.eq(DbUuid(file_id)))
            .filter(settings::Column::TrackRef.eq(track_ref))
            .one(self.db.conn())
            .await?;
        let row = settings::ActiveModel {
            id: Set(existing.map_or_else(|| DbUuid(Uuid::new_v4()), |r| r.id)),
            media_file_id: Set(DbUuid(file_id)),
            track_ref: Set(track_ref.to_owned()),
            offset_ms: Set(0),
            inserted_at: Set(now),
            updated_at: Set(now),
            resync_state: Set(Some(state.to_owned())),
            resync_score: Set(score.map(DbFloat)),
            resync_at: Set(Some(now)),
        };
        settings::Entity::insert(row)
            .on_conflict(
                OnConflict::columns([settings::Column::MediaFileId, settings::Column::TrackRef])
                    .update_columns([
                        settings::Column::ResyncState,
                        settings::Column::ResyncScore,
                        settings::Column::ResyncAt,
                        settings::Column::UpdatedAt,
                    ])
                    .to_owned(),
            )
            .exec_without_returning(self.db.conn())
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decide_gates() {
        assert_eq!(decide(500, 0, 0.0, 0), Err(Skip::NoCues));
        assert_eq!(decide(500, 0, 199.0, 199), Err(Skip::TooFewCues));
        assert_eq!(decide(500, 0, 99.0, 200), Err(Skip::LowConfidence));
        assert_eq!(decide(100, 0, 150.0, 200), Err(Skip::AlreadySynced));
        assert_eq!(decide(1000, 599_500, 150.0, 200), Err(Skip::Implausible));
        assert_eq!(decide(1000, 250, 100.0, 200), Ok(1250));
        assert_eq!(decide(-1000, 0, 130.0, 200), Ok(-1000));
    }

    #[test]
    fn cues_and_bounds() {
        let srt = "1\n00:00:01,000 --> 00:00:02,500\nhi 00:00:09,000 --> nope\n\n2\n01:02:03.004 --> 01:02:04,000\nx\n";
        let cues = cue_spans(srt);
        assert_eq!(cues, vec![(1000, 2500), (3_723_004, 3_724_000)]);
        assert_eq!(
            drop_out_of_range(cues.clone(), Some(10.0)),
            vec![(1000, 2500)]
        );
        assert_eq!(drop_out_of_range(cues.clone(), None), cues);
        assert_eq!(drop_out_of_range(vec![(0, 99_999_999)], None), vec![]);
    }
}

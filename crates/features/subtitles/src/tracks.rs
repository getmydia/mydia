//! Subtitle track listing (`Mydia.Subtitles.Extractor.list_subtitle_tracks/1`).

use std::fmt;
use std::time::Duration;

use mydia_db::types::DbUuid;
use mydia_library::files::{PlayableFile, StreamKind};
use mydia_media::{Tools, probe};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _};
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::Subtitles;
use crate::entities::subtitles;
use crate::error::SubtitlesError;
use crate::format::is_image_format;

/// A track's id: a stream index for an embedded track, the `subtitles.id`
/// for a sidecar. JSON carries the index as an integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(untagged)]
pub enum TrackId {
    Embedded(u32),
    External(Uuid),
}

impl TrackId {
    /// All digits is an embedded index, otherwise a UUID.
    pub fn parse(text: &str) -> Option<TrackId> {
        if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
            return text.parse().ok().map(TrackId::Embedded);
        }
        Uuid::parse_str(text).ok().map(TrackId::External)
    }
}

impl fmt::Display for TrackId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrackId::Embedded(index) => write!(f, "{index}"),
            TrackId::External(id) => write!(f, "{id}"),
        }
    }
}

/// One subtitle track of a media file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the flags are the track's JSON booleans"
)]
pub struct Track {
    pub track_id: TrackId,
    pub language: String,
    pub title: String,
    /// `srt`, `ass`, `vtt`, `pgs`, `vobsub`, ... (codec names for others).
    pub format: String,
    pub forced: bool,
    pub hearing_impaired: bool,
    pub embedded: bool,
    /// False for bitmap tracks.
    pub deliverable: bool,
    /// `embedded`, `provider`, `sidecar` or `upload`.
    pub origin: String,
}

/// Port of `normalize_subtitle_format/1`.
fn normalize_format(codec: Option<&str>) -> String {
    match codec {
        Some("subrip" | "mov_text") => "srt",
        Some("ass" | "ssa") => "ass",
        Some("webvtt") => "vtt",
        Some("dvd_subtitle") => "vobsub",
        Some("hdmv_pgs_subtitle") => "pgs",
        Some(other) => other,
        None => "unknown",
    }
    .to_owned()
}

/// Port of `format_language_name/1`.
fn language_name(code: &str) -> String {
    match code {
        "eng" | "en" => "English",
        "spa" | "es" => "Spanish",
        "fra" | "fr" => "French",
        "deu" | "de" => "German",
        "ita" | "it" => "Italian",
        "por" | "pt" => "Portuguese",
        "jpn" | "ja" => "Japanese",
        "kor" | "ko" => "Korean",
        "chi" | "zh" => "Chinese",
        "rus" | "ru" => "Russian",
        "ara" | "ar" => "Arabic",
        "und" => "Unknown",
        other => return other.to_uppercase(),
    }
    .to_owned()
}

fn embedded_track(
    index: u32,
    language: Option<&str>,
    title: Option<&str>,
    codec: Option<&str>,
    forced: bool,
    hearing_impaired: bool,
) -> Track {
    let language = language.unwrap_or("und").to_owned();
    let format = normalize_format(codec);
    Track {
        track_id: TrackId::Embedded(index),
        title: title.map_or_else(|| language_name(&language), str::to_owned),
        deliverable: !is_image_format(&format),
        language,
        format,
        forced,
        hearing_impaired,
        embedded: true,
        origin: "embedded".to_owned(),
    }
}

/// Forced wins over SDH when both are set.
fn external_title(row: &subtitles::Model) -> String {
    let name = language_name(&row.language);
    if row.forced {
        format!("{name} (Forced)")
    } else if row.hearing_impaired {
        format!("{name} (SDH)")
    } else {
        name
    }
}

pub(crate) fn external_track(row: &subtitles::Model) -> Track {
    Track {
        track_id: TrackId::External(row.id.0),
        language: row.language.clone(),
        title: external_title(row),
        format: row.format.clone(),
        forced: row.forced,
        hearing_impaired: row.hearing_impaired,
        embedded: false,
        deliverable: true,
        // A fixed mapping: the column is only constrained by a changeset.
        origin: match row.origin.as_str() {
            "sidecar" => "sidecar",
            "upload" => "upload",
            _ => "provider",
        }
        .to_owned(),
    }
}

impl Subtitles {
    /// Embedded tracks (from the stored stream list; a live ffprobe only when
    /// the file has none, which cannot tell forced or SDH), then sidecars.
    /// A database failure leaves the sidecars out.
    pub async fn tracks(&self, file: &PlayableFile) -> Vec<Track> {
        match self.try_tracks(file).await {
            Ok(tracks) => tracks,
            Err(error) => {
                tracing::warn!(%error, file_id = %file.id, "failed to list subtitle tracks");
                Vec::new()
            }
        }
    }

    /// [`Subtitles::tracks`] that reports a database failure.
    pub async fn try_tracks(&self, file: &PlayableFile) -> Result<Vec<Track>, SubtitlesError> {
        let mut tracks = self.embedded_tracks(file).await;
        tracks.extend(self.external_tracks(&[file.id]).await?);
        Ok(tracks)
    }

    pub(crate) async fn embedded_tracks(&self, file: &PlayableFile) -> Vec<Track> {
        if let Some(streams) = &file.streams {
            return streams
                .iter()
                .filter(|s| s.kind == Some(StreamKind::Subtitle))
                .filter_map(|s| {
                    Some(embedded_track(
                        u32::try_from(s.index?).ok()?,
                        s.language.as_deref(),
                        s.title.as_deref(),
                        s.codec.as_deref(),
                        s.is_forced == Some(true),
                        s.is_hearing_impaired == Some(true),
                    ))
                })
                .collect();
        }
        self.probe_embedded(file).await
    }

    /// Sidecar tracks of `file_ids`.
    pub(crate) async fn external_tracks(
        &self,
        file_ids: &[Uuid],
    ) -> Result<Vec<Track>, SubtitlesError> {
        let rows = self.external_by_file(file_ids).await?;
        Ok(rows.into_iter().map(|(_, track)| track).collect())
    }

    /// Sidecar tracks keyed by their media file, best rated first then by
    /// language (the database's own null ordering, as Elixir).
    pub(crate) async fn external_by_file(
        &self,
        file_ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Track)>, SubtitlesError> {
        let ids: Vec<DbUuid> = file_ids.iter().copied().map(DbUuid).collect();
        let rows = subtitles::Entity::find()
            .filter(subtitles::Column::MediaFileId.is_in(ids))
            .order_by_desc(subtitles::Column::Rating)
            .order_by_asc(subtitles::Column::Language)
            .all(self.db.conn())
            .await?;
        Ok(rows
            .iter()
            .map(|row| (row.media_file_id.0, external_track(row)))
            .collect())
    }

    /// `Extractor.embedded_tracks_via_ffprobe/1`, reading a local file or a
    /// presigned S3 input.
    async fn probe_embedded(&self, file: &PlayableFile) -> Vec<Track> {
        let Ok((input, _, _)) = self.media_input(file).await else {
            return Vec::new();
        };
        if let Some(path) = file.local_path.as_ref().filter(|p| p.is_file()) {
            let Ok(tools) = Tools::from_env() else {
                return Vec::new();
            };
            if let Ok(probed) = probe(&tools, path, Duration::from_secs(30)).await {
                return probed
                    .subtitle_tracks
                    .iter()
                    .filter_map(|t| {
                        let index = t.track_id.parse().ok()?;
                        Some(embedded_track(
                            index,
                            Some(&t.language),
                            Some(&t.title),
                            Some(&t.format),
                            false,
                            false,
                        ))
                    })
                    .collect();
            }
        }
        let Ok(tools) = Tools::from_env() else {
            return Vec::new();
        };
        let mut args: Vec<std::ffi::OsString> = [
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_streams",
            "-select_streams",
            "s",
        ]
        .into_iter()
        .map(std::ffi::OsString::from)
        .collect();
        args.push(std::ffi::OsString::from(&input));
        let Ok(out) = tools
            .run(mydia_media::Tool::Ffprobe, &args, Duration::from_secs(30))
            .await
        else {
            return Vec::new();
        };
        let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(&out) else {
            return Vec::new();
        };
        parsed
            .get("streams")
            .and_then(serde_json::Value::as_array)
            .map_or_else(Vec::new, |streams| {
                streams
                    .iter()
                    .filter_map(|stream| {
                        let index = stream
                            .get("index")
                            .and_then(serde_json::Value::as_u64)
                            .and_then(|i| u32::try_from(i).ok())?;
                        let codec = stream.get("codec_name").and_then(serde_json::Value::as_str);
                        let tags = stream.get("tags");
                        let language = tags
                            .and_then(|t| t.get("language"))
                            .and_then(serde_json::Value::as_str);
                        let title = tags
                            .and_then(|t| t.get("title"))
                            .and_then(serde_json::Value::as_str);
                        Some(embedded_track(index, language, title, codec, false, false))
                    })
                    .collect()
            })
    }
}

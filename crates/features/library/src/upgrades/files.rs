//! The audio languages a file on disk carries, and its conversion into the
//! quality scoring vocabulary (`Mydia.Upgrades.FileLanguages`,
//! `Mydia.Quality.Attrs.from_media_file/2`'s inputs).

use mydia_quality::{
    AudioLanguagePolicy, FileLanguages, HdrBase, MediaFileInput, detect_file_languages, gap,
};
use serde_json::Value;

use crate::entities::media_files;

fn hdr_base(value: Option<&str>) -> Option<HdrBase> {
    match value {
        Some("hdr10") => Some(HdrBase::Hdr10),
        Some("hdr10_plus") => Some(HdrBase::Hdr10Plus),
        Some("hlg") => Some(HdrBase::Hlg),
        _ => None,
    }
}

fn metadata_value(row: &media_files::Model) -> Value {
    row.metadata
        .as_deref()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .unwrap_or(Value::Null)
}

fn metadata_str<'a>(metadata: &'a Value, key: &str) -> Option<&'a str> {
    metadata.get(key).and_then(Value::as_str)
}

/// The ffprobe language tags of a file's audio streams
/// (`FileLanguages.detect/1`'s source tags). Untagged and `und` streams are
/// left in; [`detect_file_languages`] canonicalizes and drops them.
fn audio_language_tags(metadata: &Value) -> Vec<String> {
    metadata
        .get("streams")
        .and_then(Value::as_array)
        .map(|streams| {
            streams
                .iter()
                .filter(|stream| stream.get("type").and_then(Value::as_str) == Some("audio"))
                .filter_map(|stream| stream.get("language").and_then(Value::as_str))
                .filter(|language| !language.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// The channel count of a file's first audio stream.
pub(crate) fn audio_channel_count(metadata: &Value) -> Option<u32> {
    metadata
        .get("streams")?
        .as_array()?
        .iter()
        .find(|stream| stream.get("type").and_then(Value::as_str) == Some("audio"))?
        .get("channels")?
        .as_u64()
        .and_then(|channels| u32::try_from(channels).ok())
}

/// A stored `media_files` row as the quality comparator's input
/// (`Quality.Attrs.from_media_file/2`'s inputs plus the audio language tags).
pub(crate) fn media_file_input(row: &media_files::Model) -> MediaFileInput {
    let metadata = metadata_value(row);
    MediaFileInput {
        resolution: row.resolution.clone(),
        codec: row.codec.clone(),
        audio_codec: row.audio_codec.clone(),
        audio_codec_raw: metadata_str(&metadata, "audio_codec_raw").map(str::to_owned),
        audio_channel_count: audio_channel_count(&metadata),
        hdr_format: hdr_base(row.hdr_format.as_deref()),
        dolby_vision_profile: row
            .dolby_vision_profile
            .and_then(|profile| u32::try_from(profile).ok()),
        dolby_vision_bl_compat_id: row
            .dolby_vision_bl_compat_id
            .and_then(|id| u32::try_from(id).ok()),
        source_metadata: metadata_str(&metadata, "source").map(str::to_owned),
        relative_path: row.relative_path.clone(),
        size_bytes: row.size.and_then(|size| u64::try_from(size).ok()),
        analyzed: row.analyzed_at.is_some(),
        audio_languages: audio_language_tags(&metadata),
    }
}

/// `FileLanguages.detect/1` over a stored row: sorted canonical audio
/// languages from its streams, or unknown when no audio stream names one.
pub(crate) fn detect_file_languages_row(row: &media_files::Model) -> FileLanguages {
    detect_file_languages(&media_file_input(row))
}

/// `FileLanguages.gap?/2` for a row under `policy`.
pub(crate) fn gap_for_row(policy: Option<&AudioLanguagePolicy>, row: &media_files::Model) -> bool {
    gap(policy, &detect_file_languages_row(row))
}

/// `FileLanguages.compare/3` between two stored rows.
/// `Quality.Attrs.from_media_file/2` for a stored row, used by scoring.
#[cfg(test)]
mod tests {
    use mydia_db::types::{DbUuid, UtcSeconds};
    use mydia_quality::{LanguagePolicySource, none_preferred};
    use uuid::Uuid;

    use super::*;

    fn row(metadata: Option<Value>) -> media_files::Model {
        media_files::Model {
            id: DbUuid(Uuid::nil()),
            media_item_id: None,
            episode_id: None,
            path: None,
            size: Some(1024),
            quality_profile_id: None,
            resolution: Some("1080p".to_owned()),
            codec: Some("h264".to_owned()),
            hdr_format: None,
            audio_codec: Some("aac".to_owned()),
            bitrate: None,
            verified_at: None,
            metadata: metadata.map(|value| value.to_string()),
            inserted_at: UtcSeconds::new(chrono::Utc::now()),
            updated_at: UtcSeconds::new(chrono::Utc::now()),
            library_path_id: None,
            relative_path: Some("Movie.mkv".to_owned()),
            cover_blob: None,
            sprite_blob: None,
            vtt_blob: None,
            preview_blob: None,
            phash: None,
            generated_at: None,
            trashed_at: None,
            analyzed_at: Some(UtcSeconds::new(chrono::Utc::now())),
            analysis_attempts: 0,
            last_analysis_error: None,
            supersedes_media_file_id: None,
            segment_analysis_state: "pending".to_owned(),
            segments_analyzed_at: None,
            segment_analysis_attempts: 0,
            last_segment_analysis_error: None,
            fingerprint_blob: None,
            dolby_vision_profile: None,
            dolby_vision_bl_compat_id: None,
            hdr_backfilled_at: None,
            extra_kind: None,
            extra_source: None,
            extra_checked_at: None,
            trashed_reason: None,
        }
    }

    #[test]
    fn counts_the_channels_of_the_first_audio_stream() {
        let channels = |metadata: Value| media_file_input(&row(Some(metadata))).audio_channel_count;
        assert_eq!(
            channels(serde_json::json!({"streams": [
                {"type": "video"},
                {"type": "audio", "channels": 6},
                {"type": "audio", "channels": 2},
            ]})),
            Some(6)
        );
        assert_eq!(channels(serde_json::json!({"source": "BluRay"})), None);
    }

    #[test]
    fn extracts_canonical_audio_languages_from_audio_streams_only() {
        let file = row(Some(serde_json::json!({
            "audio_codec_raw": "TrueHD Atmos 7.1",
            "source": "BluRay",
            "streams": [
                {"type": "video", "language": "eng"},
                {"type": "audio", "language": "jpn"},
                {"type": "audio", "language": "eng"},
                {"type": "audio", "language": "und"},
                {"type": "subtitle", "language": "spa"}
            ]
        })));
        assert_eq!(
            detect_file_languages_row(&file),
            FileLanguages::Known(vec!["en".to_owned(), "ja".to_owned()])
        );
        let input = media_file_input(&file);
        assert_eq!(input.audio_codec_raw.as_deref(), Some("TrueHD Atmos 7.1"));
        assert_eq!(input.source_metadata.as_deref(), Some("BluRay"));
        assert!(input.analyzed);
        assert_eq!(input.size_bytes, Some(1024));
    }

    #[test]
    fn untagged_audio_is_unknown_and_never_a_gap() {
        let file = row(Some(serde_json::json!({
            "streams": [{"type": "audio", "language": "und"}]
        })));
        assert_eq!(detect_file_languages_row(&file), FileLanguages::Unknown);
        let policy =
            AudioLanguagePolicy::new(["original", "en"], LanguagePolicySource::Server, Some("ja"));
        assert!(!gap_for_row(Some(&policy), &file));
        let languages = detect_file_languages_row(&file);
        assert!(!none_preferred(Some(&policy), &languages));
    }
}

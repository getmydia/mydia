//! Elixir `Mydia.Library.Prune.Ranker`: which file of an eligible group to
//! keep.
//!
//! When the item has a quality profile and every file scores against it
//! (`Upgrades.Comparator.score_file/3`, through a [`ProfileScorer`]), the
//! highest score wins, so prune agrees with what the operator configured as
//! better. Otherwise a fixed fallback ranks by resolution, then bitrate,
//! then size, with codec only as a tiebreak: a low-bitrate av1 re-encode is
//! not better than a high-bitrate h264 source. A group never mixes the two
//! scales. The keeper is a proposal: an operator override wins when it
//! names a file of the group.

use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::{Group, GroupFile, SubjectType};
use crate::LibraryError;
use crate::listing::resolution_pixels;

/// What a profile scores a file on (`Quality.Attrs.from_media_file/2`'s
/// inputs), so the scorer need not read this slice's tables.
#[derive(Debug, Clone, Serialize)]
pub struct ScoredFile {
    pub id: Uuid,
    /// `false` when the file was never analyzed (always unscorable).
    pub analyzed: bool,
    pub resolution: Option<String>,
    pub codec: Option<String>,
    pub audio_codec: Option<String>,
    pub hdr_format: Option<String>,
    pub dolby_vision_profile: Option<i32>,
    pub dolby_vision_bl_compat_id: Option<i32>,
    pub bitrate: Option<i32>,
    pub size: Option<i64>,
    pub metadata: Option<Value>,
    pub relative_path: Option<String>,
    pub source: Option<String>,
    pub audio_codec_raw: Option<String>,
    pub audio_languages: Vec<String>,
}

/// `Upgrades.Comparator.score_file/3`, provided by the slice that owns
/// quality profiles.
#[async_trait]
pub trait ProfileScorer: Send + Sync {
    /// One score per file against the profile, `None` for an unscorable
    /// file (never analyzed, or the profile has no quality standards, or
    /// there is no such profile). `media_type` is `movie` or `episode`.
    async fn score(
        &self,
        profile_id: Uuid,
        media_type: &str,
        files: &[ScoredFile],
    ) -> Result<Vec<Option<f64>>, String>;
}

/// Which ranker chose the keeper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RankerKind {
    Profile,
    Fallback,
}

impl RankerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RankerKind::Profile => "profile",
            RankerKind::Fallback => "fallback",
        }
    }
}

/// The proposed outcome for one eligible group (`Prune.Decision`). `losers`
/// are in rank order, best first.
#[derive(Debug, Clone)]
pub struct Decision {
    pub group: Group,
    pub keeper: GroupFile,
    pub losers: Vec<GroupFile>,
    pub ranker: RankerKind,
    pub reason: String,
}

fn codec_rank(codec: Option<&str>) -> u8 {
    match codec.map(|c| c.trim().to_lowercase()).as_deref() {
        Some("av1") => 4,
        Some("hevc" | "h265") => 3,
        Some("h264" | "avc") => 2,
        Some("mpeg4") => 1,
        _ => 0,
    }
}

/// Bigger is better on every component; `inserted_at` negated keeps the
/// oldest on a tie, and the id makes the order total.
fn fallback_key(f: &GroupFile) -> (u32, i32, i64, u8, i64, Uuid) {
    let m = &f.model;
    (
        m.resolution.as_deref().map_or(0, resolution_pixels),
        m.bitrate.unwrap_or(0),
        m.size.unwrap_or(0),
        codec_rank(m.codec.as_deref()),
        -m.inserted_at.get().timestamp(),
        m.id.0,
    )
}

fn scored(f: &GroupFile) -> ScoredFile {
    let m = &f.model;
    let metadata = m
        .metadata
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok());
    let audio_languages = metadata
        .as_ref()
        .and_then(|v| v.get("streams"))
        .and_then(Value::as_array)
        .map(|streams| {
            streams
                .iter()
                .filter(|s| s.get("type").and_then(Value::as_str) == Some("audio"))
                .filter_map(|s| s.get("language").and_then(Value::as_str))
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    ScoredFile {
        id: m.id.0,
        analyzed: m.analyzed_at.is_some(),
        resolution: m.resolution.clone(),
        codec: m.codec.clone(),
        audio_codec: m.audio_codec.clone(),
        hdr_format: m.hdr_format.clone(),
        dolby_vision_profile: m.dolby_vision_profile,
        dolby_vision_bl_compat_id: m.dolby_vision_bl_compat_id,
        bitrate: m.bitrate,
        size: m.size,
        source: metadata
            .as_ref()
            .and_then(|v| v.get("source").and_then(Value::as_str))
            .map(str::to_owned),
        audio_codec_raw: metadata
            .as_ref()
            .and_then(|v| v.get("audio_codec_raw").and_then(Value::as_str))
            .map(str::to_owned),
        relative_path: m.relative_path.clone(),
        metadata,
        audio_languages,
    }
}

async fn rank(
    group: &Group,
    scorer: Option<&dyn ProfileScorer>,
) -> Result<(RankerKind, Vec<GroupFile>), LibraryError> {
    if let (Some(scorer), Some(profile)) = (scorer, group.media_item.quality_profile_id) {
        let media_type = match group.subject_type {
            SubjectType::Episode => "episode",
            SubjectType::Movie => "movie",
        };
        let inputs: Vec<ScoredFile> = group.files.iter().map(scored).collect();
        let profile_scores = scorer
            .score(profile.0, media_type, &inputs)
            .await
            .map_err(LibraryError::Invalid)?;
        if profile_scores.len() == group.files.len() && profile_scores.iter().all(Option::is_some) {
            let mut pairs: Vec<(f64, GroupFile)> = profile_scores
                .into_iter()
                .flatten()
                .zip(group.files.iter().cloned())
                .collect();
            // Stable: ties keep the group's order.
            pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
            return Ok((
                RankerKind::Profile,
                pairs.into_iter().map(|(_, f)| f).collect(),
            ));
        }
    }
    let mut files = group.files.clone();
    files.sort_by_key(|f| std::cmp::Reverse(fallback_key(f)));
    Ok((RankerKind::Fallback, files))
}

/// `Ranker.decide/2`: ranks the group and keeps `keeper_id` when it names
/// one of its files (an unknown id falls back to the ranked keeper).
pub async fn decide(
    group: Group,
    keeper_id: Option<Uuid>,
    scorer: Option<&dyn ProfileScorer>,
) -> Result<Decision, LibraryError> {
    let (ranker, sorted) = rank(&group, scorer).await?;
    let keeper = keeper_id
        .and_then(|id| group.files.iter().find(|f| f.id() == id).cloned())
        .or_else(|| sorted.first().cloned())
        .ok_or(LibraryError::NotFound)?;
    let losers = sorted
        .into_iter()
        .filter(|f| f.id() != keeper.id())
        .collect();
    let reason = reason_for(ranker, &keeper);
    Ok(Decision {
        group,
        keeper,
        losers,
        ranker,
        reason,
    })
}

fn reason_for(ranker: RankerKind, keeper: &GroupFile) -> String {
    match ranker {
        RankerKind::Profile => format!("Highest quality profile score ({})", describe(keeper)),
        RankerKind::Fallback => format!(
            "No quality profile, ranked by resolution then bitrate ({})",
            describe(keeper)
        ),
    }
}

/// "1080p, hevc, 2.0 Mbps": the known parts.
fn describe(f: &GroupFile) -> String {
    let m = &f.model;
    [
        m.resolution.clone(),
        m.codec.clone(),
        m.bitrate
            .map(|b| format!("{} Mbps", float_round(f64::from(b) / 1_000_000.0))),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ")
}

/// Elixir's `Float.round(x, 1)` rendered by `Kernel.to_string/1`: one
/// decimal, at least one digit after the point.
fn float_round(x: f64) -> String {
    format!("{:.1}", (x * 10.0).round() / 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_rank_is_a_tiebreak_table() {
        assert_eq!(codec_rank(Some(" AV1 ")), 4);
        assert_eq!(codec_rank(Some("h265")), 3);
        assert_eq!(codec_rank(Some("avc")), 2);
        assert_eq!(codec_rank(Some("mpeg4")), 1);
        assert_eq!(codec_rank(Some("vp9")), 0);
        assert_eq!(codec_rank(None), 0);
    }

    #[test]
    fn bitrate_label_rounds_to_one_decimal() {
        assert_eq!(float_round(2.002_656), "2.0");
        assert_eq!(float_round(8.817_626), "8.8");
        assert_eq!(float_round(12.0), "12.0");
    }
}

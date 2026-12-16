//! `streamingCandidates` (`StreamingResolver.streaming_candidates/3`).
//! Thin: the service-level work is in `crate::candidates`.

use async_graphql::{Context, Enum, ID, Object, Result, SimpleObject};
use mydia_graphql::{CtxExt as _, PeerConnection, Source};

use crate::candidates::{self, Candidate, ResolveError, Strategy, StreamingMetadata};
use crate::compat;
use crate::profile::DeviceProfile;

/// Streaming candidate strategy (includes all possible strategies).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Enum)]
#[graphql(name = "StreamingCandidateStrategy")]
pub enum StreamingCandidateStrategy {
    /// Direct file playback (no processing).
    DirectPlay,
    /// Container remux (no re-encoding).
    Remux,
    /// HLS with stream copy.
    HlsCopy,
    /// Full transcoding.
    Transcode,
}

impl From<Strategy> for StreamingCandidateStrategy {
    fn from(s: Strategy) -> Self {
        match s {
            Strategy::DirectPlay => Self::DirectPlay,
            Strategy::Remux => Self::Remux,
            Strategy::HlsCopy => Self::HlsCopy,
            Strategy::Transcode => Self::Transcode,
        }
    }
}

/// A streaming candidate option.
#[derive(Debug, Clone, SimpleObject)]
pub struct StreamingCandidate {
    /// Streaming strategy.
    pub strategy: StreamingCandidateStrategy,
    /// Full MIME type with codecs parameter.
    pub mime: String,
    /// Container format (mp4, ts, mkv, etc.).
    pub container: String,
    /// RFC 6381 video codec string.
    pub video_codec: Option<String>,
    /// RFC 6381 audio codec string.
    pub audio_codec: Option<String>,
}

impl From<Candidate> for StreamingCandidate {
    fn from(c: Candidate) -> Self {
        Self {
            strategy: c.strategy.into(),
            mime: c.mime,
            container: c.container,
            video_codec: c.video_codec,
            audio_codec: c.audio_codec,
        }
    }
}

/// Metadata about the source media file.
#[derive(Debug, Clone, SimpleObject)]
#[graphql(name = "StreamingMetadata")]
pub struct StreamingMetadataObject {
    /// Duration in seconds.
    pub duration: Option<f64>,
    /// Video width in pixels.
    pub width: Option<i64>,
    /// Video height in pixels.
    pub height: Option<i64>,
    /// Bitrate in bits per second.
    pub bitrate: Option<i64>,
    /// Resolution label (e.g., 1080p).
    pub resolution: Option<String>,
    /// HDR format for display (e.g. Dolby Vision, HDR10, HLG).
    pub hdr_format: Option<String>,
    /// Dolby Vision profile (5, 7, 8) if present.
    pub dolby_vision_profile: Option<i32>,
    /// DV base-layer compatibility id: 1 = HDR10 base, 4 = HLG base, 0 = none.
    #[graphql(name = "dolbyVisionBlCompatId")]
    pub dolby_vision_bl_compat_id: Option<i32>,
    /// Original video codec.
    pub original_codec: Option<String>,
    /// Original audio codec.
    pub original_audio_codec: Option<String>,
    /// Original container format.
    pub container: Option<String>,
    /// Audio languages this playback should prefer, most preferred first,
    /// already resolved against the item's original language. Empty means the
    /// client should not override its player's selection.
    pub preferred_audio_languages: Option<Vec<String>>,
}

impl From<StreamingMetadata> for StreamingMetadataObject {
    fn from(m: StreamingMetadata) -> Self {
        Self {
            duration: m.duration,
            width: m.width,
            height: m.height,
            bitrate: m.bitrate,
            resolution: m.resolution,
            hdr_format: m.hdr_format,
            dolby_vision_profile: m.dolby_vision_profile,
            dolby_vision_bl_compat_id: m.dolby_vision_bl_compat_id,
            original_codec: m.original_codec,
            original_audio_codec: m.original_audio_codec,
            container: m.container,
            preferred_audio_languages: Some(m.preferred_audio_languages),
        }
    }
}

/// Result of the streaming candidates query.
#[derive(Debug, Clone, SimpleObject)]
pub struct StreamingCandidatesResult {
    /// The resolved media file ID.
    pub file_id: ID,
    /// Prioritized list of streaming options.
    pub candidates: Vec<StreamingCandidate>,
    /// Source file metadata.
    pub metadata: StreamingMetadataObject,
}

/// Streaming queries, for candidate-based streaming decisions.
#[derive(Default)]
pub struct CandidatesQuery;

#[Object]
impl CandidatesQuery {
    /// Get streaming candidates for a media item.
    async fn streaming_candidates(
        &self,
        ctx: &Context<'_>,
        content_type: String,
        id: ID,
    ) -> Result<Option<StreamingCandidatesResult>> {
        let p = ctx.user()?;
        let gql = ctx.gql();
        let file = candidates::resolve_file(&gql.state, p, &content_type, &id)
            .await
            .map_err(|e| {
                if let ResolveError::Internal(err) = &e {
                    tracing::error!(%err, "streamingCandidates failed");
                }
                async_graphql::Error::new(e.message())
            })?;
        let profile = DeviceProfile::parse(gql.device_profile.as_deref());
        let mut list = candidates::for_profile(&file, &profile, compat::server_can_tonemap(&file));
        // Direct play does not fit a relay's bandwidth limits.
        if matches!(
            gql.source,
            Source::P2p {
                connection: PeerConnection::Relay
            }
        ) {
            list.retain(|c| c.strategy == Strategy::Transcode);
        }
        let audio = candidates::preferred_audio(&gql.state, p, &file).await;
        Ok(Some(StreamingCandidatesResult {
            file_id: ID::from(file.id.to_string()),
            candidates: list.into_iter().map(Into::into).collect(),
            metadata: candidates::metadata(&file, audio).into(),
        }))
    }
}

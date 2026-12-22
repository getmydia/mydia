//! Streaming candidates and metadata (`Mydia.Streaming.Candidates`), shared
//! by the REST candidates route and the GraphQL `streamingCandidates` field.
//!
//! Order is the whole point: the player takes the first candidate and
//! decides whether it can play the file untouched, so reordering changes
//! playback even though every entry is still present.

use mydia_core::auth::Principal;
use mydia_http::AppState;
use mydia_library::{FileRef, Library, LibraryError, PlayableFile};
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::codec_string::{
    audio_codec_string, build_mime_type, video_codec_string, video_codec_variants,
};
use crate::compat::{self, Decision};
use crate::prefs::Preferences;
use crate::profile::DeviceProfile;

/// The fixed transcode target (`candidates.ex`), not derived from the source.
const TRANSCODE_VIDEO: &str = "avc1.640028";
const TRANSCODE_AUDIO: &str = "mp4a.40.2";
const HLS_CONTAINER: &str = "ts";

/// How the player may get the file. Serialized as `DIRECT_PLAY`, `REMUX`,
/// `HLS_COPY` and `TRANSCODE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Strategy {
    DirectPlay,
    Remux,
    HlsCopy,
    Transcode,
}

/// One way to play a file, in the Elixir JSON shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Candidate {
    pub strategy: Strategy,
    /// `video/mp4; codecs="avc1.640028, mp4a.40.2"`.
    pub mime: String,
    pub container: String,
    /// RFC 6381 string.
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
}

/// Facts about the source file (`build_metadata_response/2`), `snake_case` on
/// the REST wire.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct StreamingMetadata {
    /// Seconds.
    pub duration: Option<f64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    /// Bits per second.
    pub bitrate: Option<i64>,
    /// `1080p`.
    pub resolution: Option<String>,
    /// `Dolby Vision`, `HDR10+`, `HDR10` or `HLG`.
    pub hdr_format: Option<String>,
    pub dolby_vision_profile: Option<i32>,
    pub dolby_vision_bl_compat_id: Option<i32>,
    pub original_codec: Option<String>,
    pub original_audio_codec: Option<String>,
    pub container: Option<String>,
    /// Most preferred first; empty means the container's own default flag
    /// should win.
    pub preferred_audio_languages: Vec<String>,
}

/// The candidates for `file` against the client's profile: the decision,
/// then [`build_with`], with HLS stream-copy dropped when the client's own
/// conditions (or HDR it cannot show) reject the stream.
pub fn for_profile(
    file: &PlayableFile,
    profile: &DeviceProfile,
    can_tonemap: bool,
) -> Vec<Candidate> {
    let decision = compat::decide(file, profile, can_tonemap);
    let copy_ok = !compat::conditions_reject(file, profile, can_tonemap);
    build_with(file, decision, copy_ok)
}

/// [`build_with`] with stream-copy variants allowed.
pub fn build(file: &PlayableFile, decision: Decision) -> Vec<Candidate> {
    build_with(file, decision, true)
}

/// `build_streaming_candidates/2`. `hls_copy_ok` only matters for
/// [`Decision::NeedsTranscoding`]: `HLS_COPY` repackages without re-encoding,
/// so it would give a client whose conditions just rejected the codec the
/// same undecodable bytes in a new container (and the player treats a
/// leading `HLS_COPY` as playable). A codec merely missing from the allowlist
/// does not suppress it.
pub fn build_with(file: &PlayableFile, decision: Decision, hls_copy_ok: bool) -> Vec<Candidate> {
    let video = video_codec_string(file.video_codec.as_deref());
    let audio = audio_codec_string(file.audio_codec.as_deref());
    let candidate = |strategy, container: &str, v: Option<&str>, a: Option<&str>| Candidate {
        strategy,
        mime: build_mime_type(container, v, a),
        container: container.to_owned(),
        video_codec: v.map(str::to_owned),
        audio_codec: a.map(str::to_owned),
    };
    let transcode = || {
        candidate(
            Strategy::Transcode,
            HLS_CONTAINER,
            Some(TRANSCODE_VIDEO),
            Some(TRANSCODE_AUDIO),
        )
    };
    match decision {
        Decision::DirectPlay => vec![
            candidate(
                Strategy::DirectPlay,
                &compat::container_format(file),
                video.as_deref(),
                audio.as_deref(),
            ),
            transcode(),
        ],
        // The remux produces fMP4, so it advertises mp4.
        Decision::NeedsRemux => vec![
            candidate(Strategy::Remux, "mp4", video.as_deref(), audio.as_deref()),
            candidate(
                Strategy::HlsCopy,
                HLS_CONTAINER,
                video.as_deref(),
                audio.as_deref(),
            ),
            transcode(),
        ],
        Decision::NeedsTranscoding => {
            let mut list: Vec<Candidate> = if hls_copy_ok {
                video_codec_variants(file.video_codec.as_deref())
                    .iter()
                    .map(|v| candidate(Strategy::HlsCopy, HLS_CONTAINER, Some(v), audio.as_deref()))
                    .collect()
            } else {
                Vec::new()
            };
            list.push(transcode());
            list
        }
    }
}

/// `build_metadata_response/2`. `preferred_audio` is resolved by the caller
/// (the viewer's per-show choice folded into the operator's list).
pub fn metadata(file: &PlayableFile, preferred_audio: Vec<String>) -> StreamingMetadata {
    StreamingMetadata {
        duration: file.duration,
        width: file.width,
        height: file.height,
        bitrate: file.bitrate,
        resolution: file.resolution.clone(),
        hdr_format: file.hdr_display().map(str::to_owned),
        dolby_vision_profile: file.dolby_vision_profile,
        dolby_vision_bl_compat_id: file.dolby_vision_bl_compat_id,
        original_codec: file.video_codec.clone(),
        original_audio_codec: file.audio_codec.clone(),
        container: file.container.clone(),
        preferred_audio_languages: preferred_audio,
    }
}

/// Why [`resolve_file`] found no file, with Elixir's texts.
#[derive(Debug)]
pub(crate) enum ResolveError {
    /// A `content_type` other than `movie`, `episode` or `file`.
    InvalidContentType,
    /// No such item or file, hidden from the caller, or trashed.
    NotFound(String),
    NoFiles,
    Internal(LibraryError),
}

impl ResolveError {
    /// The error text of both wire formats.
    pub(crate) fn message(&self) -> String {
        match self {
            Self::InvalidContentType => {
                "Invalid content type. Use 'movie', 'episode', or 'file'".to_owned()
            }
            Self::NotFound(content_type) => format!("{content_type} not found"),
            Self::NoFiles => "No media files available".to_owned(),
            Self::Internal(_) => "Internal server error".to_owned(),
        }
    }
}

/// `Candidates.resolve_media_file/3` plus the access check: the best
/// version file of a movie or episode, or a file by id. A malformed id is
/// not found, like a missing one. A never-analyzed file is analyzed first.
pub(crate) async fn resolve_file(
    state: &AppState,
    p: &Principal,
    content_type: &str,
    id: &str,
) -> Result<PlayableFile, ResolveError> {
    let make: fn(Uuid) -> FileRef = match content_type {
        "movie" => FileRef::Movie,
        "episode" => FileRef::Episode,
        // An extra is not a candidate: Elixir reads `MediaFile.versions/0`.
        "file" => FileRef::Version,
        _ => return Err(ResolveError::InvalidContentType),
    };
    let not_found = || ResolveError::NotFound(content_type.to_owned());
    let id = Uuid::parse_str(id).map_err(|_| not_found())?;
    let library = Library::from_state(state);
    let file = library
        .playable_file(p, make(id))
        .await
        .map_err(|err| match err {
            LibraryError::NotFound => not_found(),
            LibraryError::NoFiles => ResolveError::NoFiles,
            other => ResolveError::Internal(other),
        })?;
    // `Candidates.ensure_codec_info/1`: a never-analyzed file is probed now.
    Ok(library.ensure_codec_info(file).await)
}

/// The viewer's resolved audio language list for the file
/// (`AudioTrackSelector.resolved_languages/2` with their per-show choice;
/// an episode file uses its show's). Empty when it cannot be read.
pub(crate) async fn preferred_audio(
    state: &AppState,
    p: &Principal,
    file: &PlayableFile,
) -> Vec<String> {
    match Preferences::from_state(state).audio_for_file(p, file).await {
        Ok(list) => list,
        Err(error) => {
            tracing::warn!(%error, "could not resolve preferred audio languages");
            Vec::new()
        }
    }
}

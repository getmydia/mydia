//! Media files and what hangs off them (`common_types.ex`): `MediaFile`,
//! `MediaStream`, `MediaSegment`, `SubtitleTrack` and `SubtitlePreference`.
//! Subtitles and preferences come from the `subtitles` and `streaming`
//! hooks.

use std::path::Path;
use std::sync::Arc;

use async_graphql::{Context, Enum, ID, Object, QueryPathSegment, Result};
use uuid::Uuid;

use super::loaders;
use crate::entities::media_files;
use crate::files::{FileMeta, StreamInfo, StreamKind, absolute_path, hdr_display};
use crate::hooks::{SubtitleMode, SubtitlePrefData, SubtitleTrackData};

/// The root field whose files list no subtitles (`SubtitleResolver`'s
/// `under_season_episodes?/1`).
const SEASON_EPISODES: &str = "seasonEpisodes";

/// A playable video file
#[derive(Clone)]
pub struct MediaFile {
    row: Arc<media_files::Model>,
    meta: Arc<FileMeta>,
    root: Option<String>,
}

impl MediaFile {
    /// A file row with its library root (`library_paths.path`), if known.
    pub(crate) fn new(row: media_files::Model, root: Option<String>) -> MediaFile {
        let meta = FileMeta::parse(row.metadata.as_deref());
        MediaFile {
            row: Arc::new(row),
            meta: Arc::new(meta),
            root,
        }
    }

    fn id_(&self) -> Uuid {
        self.row.id.0
    }
}

/// Whether the field sits anywhere under a `seasonEpisodes` root field.
/// The path holds response keys, so an aliased `seasonEpisodes` is not
/// recognised (Absinthe matches the field identifier).
fn under_season_episodes(ctx: &Context<'_>) -> bool {
    let mut node = ctx.path_node.as_ref();
    while let Some(n) = node {
        if matches!(n.segment, QueryPathSegment::Name(SEASON_EPISODES)) {
            return true;
        }
        node = n.parent;
    }
    false
}

#[Object]
impl MediaFile {
    /// File ID
    async fn id(&self) -> ID {
        ID(self.id_().to_string())
    }

    /// Video resolution (e.g., 1080p)
    async fn resolution(&self) -> Option<&str> {
        self.row.resolution.as_deref()
    }

    /// Video codec (e.g., hevc, h264)
    async fn codec(&self) -> Option<&str> {
        self.row.codec.as_deref()
    }

    /// Audio codec (e.g., dts, aac)
    async fn audio_codec(&self) -> Option<&str> {
        self.row.audio_codec.as_deref()
    }

    /// HDR format for display (e.g. Dolby Vision, HDR10, HLG).
    async fn hdr_format(&self) -> Option<&'static str> {
        hdr_display(
            self.row.hdr_format.as_deref(),
            self.row.dolby_vision_profile,
        )
    }

    /// Dolby Vision profile (5, 7, 8) if present
    async fn dolby_vision_profile(&self) -> Option<i32> {
        self.row.dolby_vision_profile
    }

    /// DV base-layer compatibility id: 1 = HDR10 base, 4 = HLG base, 0 = none
    async fn dolby_vision_bl_compat_id(&self) -> Option<i32> {
        self.row.dolby_vision_bl_compat_id
    }

    /// File size in bytes
    async fn size(&self) -> Option<i64> {
        self.row.size
    }

    /// Bitrate in bits per second
    async fn bitrate(&self) -> Option<i32> {
        self.row.bitrate
    }

    /// Every video, audio and subtitle stream. Null when detailed capture has not run for this file yet.
    async fn streams(&self) -> Option<Vec<Option<MediaStream>>> {
        self.meta.streams().map(|streams| {
            streams
                .into_iter()
                .filter(|s| s.kind.is_some())
                .map(|s| Some(MediaStream(s)))
                .collect()
        })
    }

    /// File name without its directory
    async fn file_name(&self) -> Option<String> {
        let rel = self.row.relative_path.as_deref()?;
        Path::new(rel)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
    }

    /// Absolute directory containing the file
    async fn directory(&self) -> Option<String> {
        let path = absolute_path(self.root.as_deref(), self.row.relative_path.as_deref())?;
        Some(path.parent()?.to_string_lossy().into_owned())
    }

    /// Container format (e.g. mkv, mp4)
    async fn container(&self) -> Option<String> {
        self.meta.container()
    }

    /// Duration in seconds
    async fn duration(&self) -> Option<f64> {
        self.meta.duration()
    }

    /// Subtitle files stored alongside the media file. Unlike `subtitles`, this never probes the file.
    async fn external_subtitles(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<Vec<Option<SubtitleTrack>>>> {
        let tracks = loaders::external_subtitles(ctx, self.id_()).await?;
        Ok(Some(self.tracks(tracks)))
    }

    /// Whether this client can play this file untouched.
    async fn direct_play_supported(&self, ctx: &Context<'_>) -> Result<Option<bool>> {
        Ok(Some(loaders::direct_play_supported(ctx, self.id_()).await?))
    }

    /// Streaming URL for this file
    async fn stream_url(&self) -> Option<String> {
        Some(format!("/api/v1/stream/file/{}", self.id_()))
    }

    /// Direct play URL (no transcoding)
    async fn direct_play_url(&self) -> Option<String> {
        Some(format!(
            "/api/v1/stream/file/{}?strategy=DIRECT_PLAY",
            self.id_()
        ))
    }

    /// Available subtitle tracks (embedded and external)
    async fn subtitles(&self, ctx: &Context<'_>) -> Result<Option<Vec<Option<SubtitleTrack>>>> {
        if under_season_episodes(ctx) {
            return Ok(Some(Vec::new()));
        }
        let tracks = loaders::subtitle_tracks(ctx, self.id_()).await?;
        Ok(Some(self.tracks(tracks)))
    }

    /// The subtitle this viewer should get. Null when neither the viewer nor the operator has an opinion.
    async fn preferred_subtitle(&self, ctx: &Context<'_>) -> Result<Option<SubtitlePreference>> {
        Ok(loaders::preferred_subtitle(ctx, self.id_())
            .await?
            .map(SubtitlePreference))
    }

    /// Skippable segments (intro, credits). Empty when detection has not run or found nothing.
    async fn segments(&self, ctx: &Context<'_>) -> Result<Vec<MediaSegment>> {
        Ok(loaders::segments(ctx, self.id_())
            .await?
            .into_iter()
            .filter_map(|s| {
                Some(MediaSegment {
                    kind: SegmentType::parse(&s.kind)?,
                    start_ms: s.start_ms,
                    end_ms: s.end_ms,
                })
            })
            .collect())
    }
}

impl MediaFile {
    fn tracks(&self, tracks: Vec<SubtitleTrackData>) -> Vec<Option<SubtitleTrack>> {
        tracks
            .into_iter()
            .map(|t| {
                Some(SubtitleTrack {
                    file: self.id_(),
                    track: t,
                })
            })
            .collect()
    }
}

/// What kind of elementary stream this is
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum MediaStreamType {
    /// Video stream
    Video,
    /// Audio stream
    Audio,
    /// Subtitle stream
    Subtitle,
}

/// One elementary stream of a media file, as reported by ffprobe.
pub struct MediaStream(StreamInfo);

#[Object]
impl MediaStream {
    /// Stream index within the container
    async fn index(&self) -> Option<i64> {
        self.0.index
    }

    #[graphql(name = "type")]
    async fn kind(&self) -> MediaStreamType {
        match self.0.kind {
            Some(StreamKind::Audio) => MediaStreamType::Audio,
            Some(StreamKind::Subtitle) => MediaStreamType::Subtitle,
            // Streams without a type are left out of `MediaFile.streams`.
            Some(StreamKind::Video) | None => MediaStreamType::Video,
        }
    }

    /// Short codec name (e.g. hevc, truehd, subrip)
    async fn codec(&self) -> Option<&str> {
        self.0.codec.as_deref()
    }

    /// Descriptive codec name
    async fn codec_long(&self) -> Option<&str> {
        self.0.codec_long.as_deref()
    }

    /// Codec profile (e.g. Main 10)
    async fn profile(&self) -> Option<&str> {
        self.0.profile.as_deref()
    }

    /// Codec level, as ffprobe's integer
    async fn level(&self) -> Option<i64> {
        self.0.level
    }

    /// ISO 639-2 language code from container tags
    async fn language(&self) -> Option<&str> {
        self.0.language.as_deref()
    }

    /// Track title from container tags
    async fn title(&self) -> Option<&str> {
        self.0.title.as_deref()
    }

    /// Stream bitrate in bits per second
    async fn bitrate(&self) -> Option<i64> {
        self.0.bitrate
    }

    async fn is_default(&self) -> Option<bool> {
        self.0.is_default
    }

    async fn is_forced(&self) -> Option<bool> {
        self.0.is_forced
    }

    async fn is_hearing_impaired(&self) -> Option<bool> {
        self.0.is_hearing_impaired
    }

    async fn is_commentary(&self) -> Option<bool> {
        self.0.is_commentary
    }

    async fn width(&self) -> Option<i64> {
        self.0.width
    }

    async fn height(&self) -> Option<i64> {
        self.0.height
    }

    /// Average frame rate in frames per second
    async fn frame_rate(&self) -> Option<f64> {
        self.0.frame_rate
    }

    async fn pixel_format(&self) -> Option<&str> {
        self.0.pixel_format.as_deref()
    }

    async fn bit_depth(&self) -> Option<i64> {
        self.0.bit_depth
    }

    async fn color_space(&self) -> Option<&str> {
        self.0.color_space.as_deref()
    }

    async fn color_transfer(&self) -> Option<&str> {
        self.0.color_transfer.as_deref()
    }

    async fn color_primaries(&self) -> Option<&str> {
        self.0.color_primaries.as_deref()
    }

    /// Dolby Vision profile, when present
    async fn dolby_vision_profile(&self) -> Option<i64> {
        self.0.dolby_vision_profile
    }

    /// Display aspect ratio (e.g. 16:9)
    async fn aspect_ratio(&self) -> Option<&str> {
        self.0.aspect_ratio.as_deref()
    }

    async fn channels(&self) -> Option<i64> {
        self.0.channels
    }

    /// Channel layout (e.g. 5.1, 7.1)
    async fn channel_layout(&self) -> Option<&str> {
        self.0.channel_layout.as_deref()
    }

    /// Sample rate in Hz
    async fn sample_rate(&self) -> Option<i64> {
        self.0.sample_rate
    }
}

/// A region of a media file a viewer may want to skip
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum SegmentType {
    /// Opening theme
    Intro,
    /// Closing credits
    Credits,
    /// Commercial break, from an EDL sidecar
    Commercial,
}

impl SegmentType {
    fn parse(raw: &str) -> Option<SegmentType> {
        match raw {
            "intro" => Some(SegmentType::Intro),
            "credits" => Some(SegmentType::Credits),
            "commercial" => Some(SegmentType::Commercial),
            _ => None,
        }
    }
}

/// A detected skippable segment.
#[derive(async_graphql::SimpleObject, Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaSegment {
    /// Which kind of segment this is
    #[graphql(name = "type")]
    pub kind: SegmentType,
    /// Segment start, milliseconds
    pub start_ms: i32,
    /// Segment end, milliseconds
    pub end_ms: i32,
}

/// Subtitle format
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum SubtitleFormat {
    /// SubRip Text
    Srt,
    /// WebVTT
    Vtt,
    /// Advanced SubStation Alpha
    Ass,
    /// SubStation Alpha
    Ssa,
    /// Presentation Graphic Stream (image-based)
    Pgs,
    /// VobSub (image-based)
    Vobsub,
    /// Unknown format
    Unknown,
}

impl SubtitleFormat {
    /// The format as the subtitle routes and hook take it (`Atom.to_string/1`).
    pub fn as_str(self) -> &'static str {
        match self {
            SubtitleFormat::Srt => "srt",
            SubtitleFormat::Vtt => "vtt",
            SubtitleFormat::Ass => "ass",
            SubtitleFormat::Ssa => "ssa",
            SubtitleFormat::Pgs => "pgs",
            SubtitleFormat::Vobsub => "vobsub",
            SubtitleFormat::Unknown => "unknown",
        }
    }
}

/// A subtitle track available for a media file
pub struct SubtitleTrack {
    file: Uuid,
    track: SubtitleTrackData,
}

impl SubtitleTrack {
    /// A track of `file`, for a field outside `library` that returns one
    /// (`downloadSubtitle`).
    pub fn new(file: Uuid, track: SubtitleTrackData) -> Self {
        Self { file, track }
    }
}

#[Object]
impl SubtitleTrack {
    /// Track identifier (integer for embedded, UUID for external)
    async fn track_id(&self) -> &str {
        &self.track.track_id
    }

    /// ISO 639-2 language code (e.g., 'eng', 'spa')
    async fn language(&self) -> &str {
        &self.track.language
    }

    /// Display title (e.g., 'English', 'Spanish (Forced)')
    async fn title(&self) -> &str {
        &self.track.title
    }

    /// Subtitle format (srt, vtt, ass, etc.)
    async fn format(&self) -> &str {
        &self.track.format
    }

    /// Whether the subtitle is embedded in the media file
    async fn embedded(&self) -> bool {
        self.track.embedded
    }

    /// Whether this track can be delivered as text. False for image-based subtitles (PGS, VobSub), which play only in direct mode
    async fn deliverable(&self) -> bool {
        self.track.deliverable
    }

    /// Whether this track subtitles only foreign dialogue and signs, rather than everything
    async fn forced(&self) -> bool {
        self.track.forced
    }

    /// Whether this track includes sound descriptions for deaf and hard-of-hearing viewers (SDH)
    async fn hearing_impaired(&self) -> bool {
        self.track.hearing_impaired
    }

    /// Subtitle body in the requested format. Null when the track is not deliverable
    async fn content(
        &self,
        ctx: &Context<'_>,
        #[graphql(default_with = "Some(SubtitleFormat::Vtt)")] format: Option<SubtitleFormat>,
    ) -> Result<Option<String>> {
        if !self.track.deliverable {
            return Ok(None);
        }
        let format = format.unwrap_or(SubtitleFormat::Vtt).as_str();
        loaders::subtitle_content(ctx, self.file, &self.track.track_id, format).await
    }

    /// URL to download this subtitle in the requested format
    async fn url(
        &self,
        #[graphql(default_with = "Some(SubtitleFormat::Vtt)")] format: Option<SubtitleFormat>,
    ) -> Option<String> {
        let format = format.unwrap_or(SubtitleFormat::Vtt).as_str();
        Some(format!(
            "/api/player/v1/subtitles/file/{}/{}?format={format}",
            self.file, self.track.track_id
        ))
    }
}

/// Whether a remembered subtitle choice names a track or turns subtitles off
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum SubtitlePreferenceMode {
    /// The viewer turned subtitles off for this show or film
    Off,
    /// The viewer wants a track matching this descriptor
    Track,
}

/// The subtitle a client should select for this file, described rather than named.
pub struct SubtitlePreference(pub SubtitlePrefData);

#[Object]
impl SubtitlePreference {
    async fn mode(&self) -> SubtitlePreferenceMode {
        match self.0.mode {
            SubtitleMode::Off => SubtitlePreferenceMode::Off,
            SubtitleMode::Track => SubtitlePreferenceMode::Track,
        }
    }

    /// Null exactly when mode is OFF
    async fn language(&self) -> Option<&str> {
        self.0.language.as_deref()
    }

    /// Prefer a track that subtitles only foreign dialogue and signs
    async fn forced(&self) -> bool {
        self.0.forced
    }

    /// Prefer a track carrying sound descriptions (SDH)
    async fn hearing_impaired(&self) -> bool {
        self.0.hearing_impaired
    }

    /// The title of the track originally picked, used only to break a tie between candidates that already match on language and flags
    async fn track_title(&self) -> Option<&str> {
        self.0.track_title.as_deref()
    }
}

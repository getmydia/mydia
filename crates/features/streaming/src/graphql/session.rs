//! Session and preference mutations (`StreamingResolver`):
//! `startStreamingSession`, `endStreamingSession`,
//! `setAudioLanguagePreference` and `setSubtitlePreference`. Thin: the HLS
//! manager and [`Preferences`] do the work.

use std::time::Duration;

use async_graphql::{Context, Enum, ID, Object, Result, SimpleObject};
use mydia_core::auth::Principal;
use mydia_graphql::{CtxExt as _, PeerConnection, RequireAuth, Source};
use mydia_http::AppState;
use mydia_library::graphql::{SubtitlePreference, SubtitlePreferenceMode};
use mydia_library::hooks::SubtitleMode;
use mydia_library::{FileRef, Library, PlayableFile};
use uuid::Uuid;

use super::playback::err;
use crate::hls::access;
use crate::hls::args::PlaylistMode as Mode;
use crate::hls::manager::{HlsManager, HlsMode, SessionOpts};
use crate::hls::plan;
use crate::playback::{PlaybackError, publish_started};
use crate::prefs::{Preferences, SubtitleChoice};

/// `@relay_bitrate_cap`, kbps.
pub const RELAY_BITRATE_CAP: i64 = 2000;
/// `@relay_height_cap`: 2000 kbps cannot carry 1080p well.
pub const RELAY_HEIGHT_CAP: i64 = 720;

/// `@inline_probe_budget_ms`: how long `startStreamingSession` waits for a
/// never-analyzed file's ffprobe before starting without a known duration.
/// The probe keeps running in the background and writes the metadata.
pub const INLINE_PROBE_BUDGET: Duration = Duration::from_secs(3);

/// Streaming strategy for HLS sessions
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum StreamingStrategy {
    /// HLS with stream copy (no transcoding)
    HlsCopy,
    /// Full transcoding to HLS
    Transcode,
}

/// How much of the media a streaming session's playlist covers
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum PlaylistMode {
    /// The playlist covers the whole file and every segment is addressable immediately. Seeking is a plain seek.
    Full,
    /// The playlist grows as FFmpeg transcodes and covers only what has been produced. Seeking outside it requires a new session.
    Window,
}

/// Result of starting a streaming session
#[derive(SimpleObject)]
pub struct StreamingSessionResult {
    /// The HLS session identifier
    pub session_id: String,
    /// Media duration in seconds (if known)
    pub duration: Option<f64>,
    /// Real media position, in seconds, at which the stream begins. Clients must map stream-local positions by this offset. Absent or 0 means the stream starts at the beginning.
    pub start_position: Option<i32>,
    /// Total kbps cap the server actually applied, which may be lower than requested on a relay connection. Null means uncapped. Clients should label the quality control from this, not from what they asked for.
    pub max_bitrate: Option<i32>,
    /// Output height ceiling the server actually applied, which may be lower than requested on a relay connection. Null means the source resolution is preserved.
    pub max_height: Option<i32>,
    /// The playlist mode this session actually serves, which may be WINDOW even when FULL was requested. In FULL the playlist covers the whole file, positions are real media positions, and start_position is always 0. In WINDOW, start_position is the offset the stream begins at.
    pub playlist_mode: PlaylistMode,
}

/// Outcome of remembering a viewer's audio language choice
#[derive(SimpleObject)]
pub struct AudioLanguagePreferenceResult {
    /// The show or film the preference was stored against
    pub media_item_id: ID,
    /// The remembered language, or null if the choice was forgotten
    pub language: Option<String>,
    /// The full preference list now in effect for this item, most preferred first, with the new choice already folded in. A client can apply this directly rather than re-querying streamingCandidates.
    pub preferred_audio_languages: Option<Vec<String>>,
}

/// Outcome of remembering a viewer's subtitle choice
#[derive(SimpleObject)]
pub struct SubtitlePreferenceResult {
    /// The show or film the preference was stored against
    pub media_item_id: ID,
    /// The choice now in effect for this item
    pub preference: Option<SubtitlePreference>,
}

/// `effective_quality/3`: a non-positive cap is no cap; a relay peer is
/// held to [`RELAY_BITRATE_CAP`] and [`RELAY_HEIGHT_CAP`] whatever it asks.
pub fn effective_quality(
    relay: bool,
    bitrate: Option<i32>,
    height: Option<i32>,
) -> (Option<i64>, Option<i64>) {
    let positive = |v: Option<i32>| v.filter(|v| *v > 0).map(i64::from);
    let (bitrate, height) = (positive(bitrate), positive(height));
    if relay {
        (
            Some(bitrate.unwrap_or(RELAY_BITRATE_CAP).min(RELAY_BITRATE_CAP)),
            Some(height.unwrap_or(RELAY_HEIGHT_CAP).min(RELAY_HEIGHT_CAP)),
        )
    } else {
        (bitrate, height)
    }
}

/// `clamp_start_position/2`: inside the media, so a corrupt resume point
/// cannot start past the end.
pub fn clamp_start_position(position: Option<i32>, duration: Option<f64>) -> u64 {
    let Some(position) = position.filter(|p| *p > 0) else {
        return 0;
    };
    let position = u64::try_from(position).unwrap_or(0);
    match duration {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "`trunc/1` of a positive duration in seconds"
        )]
        Some(d) if d > 0.0 => position.min((d.trunc() as u64).saturating_sub(1)),
        _ => position,
    }
}

fn to_i32(v: Option<i64>) -> Option<i32> {
    v.and_then(|v| i32::try_from(v).ok())
}

/// The file `id` when `p` may play it (a missing, hidden or malformed one
/// is `None`, as Elixir folds them together).
async fn load_file(ctx: &Context<'_>, p: &Principal, id: &str) -> Option<PlayableFile> {
    let id = Uuid::parse_str(id).ok()?;
    Library::from_state(&ctx.gql().state)
        .playable_file(p, FileRef::File(id))
        .await
        .ok()
}

/// `StreamingResolver.ensure_duration_known/2`: only a never-analyzed file
/// (`analyzed_at` NULL) is touched; an analyzed one is returned as it is,
/// even without a duration. A never-analyzed file is probed through [`Library::ensure_codec_info`] inline for at most
/// [`INLINE_PROBE_BUDGET`]; a slow probe finishes in the background (writing
/// its metadata for the next play) and this session starts without a known
/// duration.
pub async fn ensure_duration_known(state: &AppState, file: PlayableFile) -> PlayableFile {
    let original = file.clone();
    let library = Library::from_state(state);
    if library.is_analyzed(file.id).await {
        return file;
    }
    let probe = tokio::spawn(async move { library.ensure_codec_info(file).await });
    if let Ok(Ok(probed)) = tokio::time::timeout(INLINE_PROBE_BUDGET, probe).await {
        probed
    } else {
        tracing::info!(
            file_id = %original.id,
            budget_ms = INLINE_PROBE_BUDGET.as_millis(),
            "ffprobe exceeded the inline budget; starting the session without a known duration"
        );
        original
    }
}

/// The file's item for a per-show preference, with Elixir's errors.
async fn preference_target(
    ctx: &Context<'_>,
    p: &Principal,
    file_id: &ID,
) -> Result<(PlayableFile, Uuid)> {
    let Some(file) = load_file(ctx, p, file_id).await else {
        return Err(async_graphql::Error::new("File not found"));
    };
    match prefs(ctx).item_of(&file).await.map_err(|e| err(&e))? {
        Some(item) => Ok((file, item)),
        None => Err(async_graphql::Error::new(
            "File is not attached to a show or film",
        )),
    }
}

fn prefs(ctx: &Context<'_>) -> Preferences {
    Preferences::from_state(&ctx.gql().state)
}

/// Session and preference mutations.
#[derive(Default)]
pub struct SessionMutation;

#[Object]
impl SessionMutation {
    /// Start an HLS streaming session for a media file
    #[graphql(guard = "RequireAuth")]
    #[expect(clippy::too_many_arguments, reason = "the field's arguments")]
    async fn start_streaming_session(
        &self,
        ctx: &Context<'_>,
        file_id: ID,
        strategy: StreamingStrategy,
        #[graphql(desc = "Total kbps cap (video + audio), e.g. 2000")] max_bitrate: Option<i32>,
        #[graphql(desc = "Output height ceiling in pixels, e.g. 720. Preserves aspect ratio")]
        max_height: Option<i32>,
        #[graphql(
            desc = "Real media position, in seconds, at which to begin transcoding. Optional; omitted or 0 starts at the beginning."
        )]
        start_position: Option<i32>,
        #[graphql(
            desc = "Ask for a full-length playlist covering the whole file, which makes seeking a plain seek. Omitted means WINDOW, the growing playlist older clients expect. A server that cannot determine the media duration answers WINDOW even when FULL was requested; read the mode back from the result rather than assuming."
        )]
        playlist_mode: Option<PlaylistMode>,
    ) -> Result<Option<StreamingSessionResult>> {
        let p = ctx.user()?;
        let gql = ctx.gql();
        let failed = || async_graphql::Error::new("Failed to start streaming session");
        let relay = matches!(
            gql.source,
            Source::P2p {
                connection: PeerConnection::Relay
            }
        );
        let (max_bitrate, height) = effective_quality(relay, max_bitrate, max_height);
        let max_height = plan::effective_max_height(&gql.state.config.current(), height);
        let Some(file) = load_file(ctx, p, &file_id).await else {
            tracing::error!(file_id = %file_id.0, "failed to start streaming session: file not found");
            return Err(failed());
        };
        let file = ensure_duration_known(&gql.state, file).await;
        let duration = file.duration;
        let audio = crate::candidates::preferred_audio(&gql.state, p, &file).await;
        let opts = SessionOpts {
            mode: match strategy {
                StreamingStrategy::HlsCopy => HlsMode::Copy,
                StreamingStrategy::Transcode => HlsMode::Transcode,
            },
            max_bitrate,
            max_height,
            start_position: clamp_start_position(start_position, duration),
            playlist_mode: match playlist_mode.unwrap_or(PlaylistMode::Window) {
                PlaylistMode::Full => Mode::Full,
                PlaylistMode::Window => Mode::Window,
            },
            audio_override: (!audio.is_empty()).then_some(audio),
        };
        let Some(manager) = gql.state.services.get::<HlsManager>() else {
            tracing::error!("no HLS session manager registered");
            return Err(failed());
        };
        let info = access::start(&gql.state, &manager, p, &file, opts)
            .await
            .map_err(|error| {
                tracing::error!(%error, "failed to start streaming session");
                failed()
            })?;
        // As Elixir, every start is a play, also when the session was reused.
        publish_started(&gql.state.events, p.user_id, &file);
        let (playlist_mode, start) = match info.playlist_mode {
            Mode::Full => (PlaylistMode::Full, 0),
            Mode::Window => (PlaylistMode::Window, info.effective_start_position),
        };
        Ok(Some(StreamingSessionResult {
            session_id: info.id.to_string(),
            duration,
            start_position: Some(i32::try_from(start).unwrap_or(i32::MAX)),
            max_bitrate: to_i32(max_bitrate),
            max_height: to_i32(max_height),
            playlist_mode,
        }))
    }

    /// End an HLS streaming session
    #[graphql(guard = "RequireAuth")]
    async fn end_streaming_session(
        &self,
        ctx: &Context<'_>,
        session_id: String,
    ) -> Result<Option<bool>> {
        let p = ctx.user()?;
        // A session that is gone or someone else's is fine (it may have
        // timed out).
        if let (Ok(sid), Some(manager)) = (
            Uuid::parse_str(&session_id),
            ctx.gql().state.services.get::<HlsManager>(),
        ) {
            manager.end(p, sid).await;
        }
        Ok(Some(true))
    }

    /// Remember which audio language this viewer wants for a show or film
    #[graphql(guard = "RequireAuth")]
    async fn set_audio_language_preference(
        &self,
        ctx: &Context<'_>,
        #[graphql(
            desc = "Any file of the show or film. The preference is stored against the item it belongs to, so a choice made on one episode applies to the rest."
        )]
        file_id: ID,
        #[graphql(
            desc = "Language code to remember, e.g. \"eng\". Null forgets the choice and returns this item to the device and server defaults."
        )]
        language: Option<String>,
    ) -> Result<Option<AudioLanguagePreferenceResult>> {
        let p = ctx.user()?;
        let (_file, item) = preference_target(ctx, p, &file_id).await?;
        let service = prefs(ctx);
        let stored = match service
            .set_audio_language(p.user_id, item, language.as_deref())
            .await
        {
            Ok(stored) => stored,
            Err(PlaybackError::Invalid(errors)) => {
                tracing::warn!(?errors, "rejected audio language preference");
                return Err(async_graphql::Error::new("Invalid audio language"));
            }
            Err(e) => return Err(err(&e)),
        };
        let list = service.resolved_audio(p, item).await.map_err(|e| err(&e))?;
        Ok(Some(AudioLanguagePreferenceResult {
            media_item_id: ID(item.to_string()),
            language: stored,
            preferred_audio_languages: Some(list),
        }))
    }

    /// Remember which subtitle this viewer wants for a show or film
    #[graphql(guard = "RequireAuth")]
    #[expect(clippy::too_many_arguments, reason = "the field's arguments")]
    async fn set_subtitle_preference(
        &self,
        ctx: &Context<'_>,
        #[graphql(
            desc = "Any file of the show or film. The preference is stored against the item it belongs to, so a choice made on one episode applies to the rest."
        )]
        file_id: ID,
        #[graphql(
            desc = "TRACK to remember a subtitle, OFF to remember that there should be none"
        )]
        mode: SubtitlePreferenceMode,
        #[graphql(desc = "Required with TRACK, and must be omitted with OFF")] language: Option<
            String,
        >,
        #[graphql(desc = "Whether the picked track was a forced one")] forced: Option<bool>,
        #[graphql(desc = "Whether the picked track was an SDH one")] hearing_impaired: Option<bool>,
        #[graphql(desc = "The picked track's title, stored as a tiebreak for later matching")]
        track_title: Option<String>,
    ) -> Result<Option<SubtitlePreferenceResult>> {
        let p = ctx.user()?;
        let (file, item) = preference_target(ctx, p, &file_id).await?;
        let service = prefs(ctx);
        let choice = SubtitleChoice {
            mode: match mode {
                SubtitlePreferenceMode::Off => SubtitleMode::Off,
                SubtitlePreferenceMode::Track => SubtitleMode::Track,
            },
            language,
            forced: forced.unwrap_or(false),
            hearing_impaired: hearing_impaired.unwrap_or(false),
            track_title,
        };
        match service.set_subtitle(p.user_id, item, &choice).await {
            Ok(()) => {}
            Err(PlaybackError::Invalid(errors)) => {
                tracing::warn!(?errors, "rejected subtitle preference");
                return Err(async_graphql::Error::new("Invalid subtitle preference"));
            }
            Err(e) => return Err(err(&e)),
        }
        let preference = service
            .subtitle_for_file(p.user_id, &file)
            .await
            .map_err(|e| err(&e))?;
        Ok(Some(SubtitlePreferenceResult {
            media_item_id: ID(item.to_string()),
            preference: preference.map(SubtitlePreference),
        }))
    }
}

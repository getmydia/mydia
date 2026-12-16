//! The player GraphQL fields this slice owns, merged by the server into
//! `RootQueryType` and `RootMutationType` (conventions: `mydia_graphql`):
//! `subtitleContent`, `subtitleTrackSettings`, `subtitleSearch`
//! (`SubtitleResolver`, `SubtitleSettingsResolver`, `SubtitleSearchResolver`)
//! and `setSubtitleOffset`, `downloadSubtitle`.
//!
//! Provider search is not ported yet (Phase 3): `subtitleSearch` finds
//! nothing and `downloadSubtitle` fails.

#![allow(
    clippy::doc_markdown,
    reason = "doc comments are the GraphQL descriptions, verbatim from Elixir's SDL"
)]

use async_graphql::{Context, ID, MergedObject, Object, Result, SimpleObject};
use mydia_graphql::{CtxExt as _, RequireAuth};
use mydia_library::graphql::{SubtitleFormat, SubtitleTrack};
use mydia_library::{FileRef, Library, PlayableFile};
use uuid::Uuid;

use crate::Subtitles;
use crate::error::SubtitlesError;
use crate::format::Fmt;

/// A subtitle available from a provider, not yet downloaded
#[derive(SimpleObject, Clone)]
pub struct SubtitleCandidate {
    /// Opaque signed handle. Pass to downloadSubtitle. Valid for 15 minutes
    pub token: String,
    /// ISO 639-1 language code
    pub language: String,
    /// Provider's file name for this subtitle, usually the release it matches
    pub release_name: Option<String>,
    pub format: String,
    pub rating: Option<f64>,
    pub download_count: Option<i32>,
    pub hearing_impaired: bool,
    /// Whether the provider matched this subtitle by media file hash, the strongest signal
    pub hash_match: bool,
    pub score: i32,
    pub provider_name: String,
}

/// Outcome of consulting one subtitle provider
#[derive(SimpleObject, Clone)]
pub struct SubtitleProviderStatus {
    pub name: String,
    pub quota_remaining: Option<i32>,
    pub quota_total: Option<i32>,
    /// Null when the provider answered. A message when it did not
    pub error: Option<String>,
}

/// Results of a subtitle search across every enabled provider
#[derive(SimpleObject, Clone)]
pub struct SubtitleSearchPayload {
    pub results: Vec<SubtitleCandidate>,
    pub providers: Vec<SubtitleProviderStatus>,
}

/// A stored correction for one subtitle track.
///
/// Deliberately not a field on `SubtitleTrack`. That type is selected through
/// `MediaFileFragment`, which the player uses on the path to playback, and
/// GraphQL rejects an entire document containing an unknown field. A player
/// selecting an offset field there against an older server would lose playback
/// entirely rather than just the offsets. As a standalone root query this fails
/// on its own and degrades to "no offsets".
#[derive(SimpleObject, Clone)]
pub struct SubtitleTrackSetting {
    /// The track this applies to: a stream index for an embedded track, or a subtitle id
    pub track_ref: String,
    /// Milliseconds to shift every cue. Positive shows the subtitle later
    pub offset_ms: i32,
}

/// Root query fields owned by `subtitles`.
#[derive(Default, MergedObject)]
pub struct SubtitlesQuery(SubtitleQueries);

/// Root mutation fields owned by `subtitles`.
#[derive(Default, MergedObject)]
pub struct SubtitlesMutation(SubtitleMutations);

fn service(ctx: &Context<'_>) -> Subtitles {
    Subtitles::from_state(&ctx.gql().state)
}

/// The file as the caller may see it. A hidden, trashed or missing file, and
/// an id that is no UUID, all give `None`.
async fn visible_file(ctx: &Context<'_>, id: &ID) -> Result<Option<PlayableFile>> {
    let Ok(id) = Uuid::parse_str(&id.0) else {
        return Ok(None);
    };
    match Library::from_state(&ctx.gql().state)
        .playable_file(ctx.user()?, FileRef::File(id))
        .await
    {
        Ok(file) => Ok(Some(file)),
        Err(mydia_library::LibraryError::NotFound | mydia_library::LibraryError::NoFiles) => {
            Ok(None)
        }
        Err(e) => Err(async_graphql::Error::new(e.to_string())),
    }
}

/// The subtitle root queries.
#[derive(Default)]
pub struct SubtitleQueries;

#[Object]
impl SubtitleQueries {
    /// Search every enabled subtitle provider for a media file
    #[graphql(guard = "RequireAuth")]
    async fn subtitle_search(
        &self,
        ctx: &Context<'_>,
        media_file_id: ID,
        #[graphql(desc = "ISO 639-1 codes, for example [\"en\", \"es\"]")] languages: Vec<String>,
    ) -> Result<SubtitleSearchPayload> {
        let _ = languages;
        if visible_file(ctx, &media_file_id).await?.is_none() {
            return Err("Media file not found".into());
        }
        Ok(SubtitleSearchPayload {
            results: Vec::new(),
            providers: Vec::new(),
        })
    }

    /// Fetch one subtitle track's body directly, without resolving every track
    /// on the media file. There is no root `mediaFile(id:)` query and
    /// `MediaFile` does not implement `Node`, so this field takes the media file
    /// id and track id together rather than nesting through a movie or episode.
    #[graphql(guard = "RequireAuth")]
    async fn subtitle_content(
        &self,
        ctx: &Context<'_>,
        media_file_id: ID,
        track_id: String,
        #[graphql(default_with = "Some(SubtitleFormat::Vtt)")] format: Option<SubtitleFormat>,
    ) -> Result<Option<String>> {
        let Some(file) = visible_file(ctx, &media_file_id).await? else {
            return Ok(None);
        };
        let format = format.unwrap_or(SubtitleFormat::Vtt).as_str();
        let Ok(format) = Fmt::parse(format) else {
            return Ok(None);
        };
        match service(ctx).deliver(&file, &track_id, format).await {
            Ok(body) => Ok(Some(body)),
            Err(error) => {
                tracing::warn!(%error, file_id = %file.id, track_id, "subtitle content unavailable");
                Ok(None)
            }
        }
    }

    /// Stored timing corrections for a media file's subtitle tracks. Tracks with
    /// no correction are absent rather than reported as zero.
    #[graphql(guard = "RequireAuth")]
    async fn subtitle_track_settings(
        &self,
        ctx: &Context<'_>,
        media_file_id: ID,
    ) -> Result<Vec<SubtitleTrackSetting>> {
        let Some(file) = visible_file(ctx, &media_file_id).await? else {
            return Ok(Vec::new());
        };
        let rows = service(ctx)
            .offsets(file.id)
            .await
            .map_err(|e| gql_err(&e))?;
        Ok(rows
            .into_iter()
            .map(|(track_ref, offset_ms)| SubtitleTrackSetting {
                track_ref,
                offset_ms,
            })
            .collect())
    }
}

fn gql_err(e: &SubtitlesError) -> async_graphql::Error {
    async_graphql::Error::new(e.to_string())
}

/// The subtitle root mutations.
#[derive(Default)]
pub struct SubtitleMutations;

#[Object]
impl SubtitleMutations {
    /// Download a subtitle candidate returned by subtitleSearch
    #[graphql(guard = "RequireAuth")]
    #[allow(clippy::unused_async, reason = "async-graphql resolvers are async")]
    async fn download_subtitle(
        &self,
        _ctx: &Context<'_>,
        media_file_id: ID,
        token: String,
    ) -> Result<SubtitleTrack> {
        let _ = (media_file_id, token);
        Err("Subtitle providers are not available yet".into())
    }

    /// Store a timing correction for one subtitle track
    #[graphql(guard = "RequireAuth")]
    async fn set_subtitle_offset(
        &self,
        ctx: &Context<'_>,
        media_file_id: ID,
        track_ref: String,
        offset_ms: i32,
    ) -> Result<SubtitleTrackSetting> {
        if !ctx.user()?.can_edit_media() {
            return Err("You do not have permission to change subtitle timing".into());
        }
        let Some(file) = visible_file(ctx, &media_file_id).await? else {
            return Err("Media file not found".into());
        };
        let (track_ref, offset_ms) = service(ctx)
            .set_offset(file.id, &track_ref, offset_ms)
            .await
            .map_err(|e| gql_err(&e))?;
        Ok(SubtitleTrackSetting {
            track_ref,
            offset_ms,
        })
    }
}

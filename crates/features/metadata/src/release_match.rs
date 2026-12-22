//! The metadata side of downloading a release from the `/search` page
//! (`MydiaWeb.SearchLive.ReleaseAdd`): which title a release name stands for.
//! Adding the title and grabbing the release go through the library add routes
//! and the indexers' grab route.

use std::sync::LazyLock;

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use mydia_core::auth::Restrictions;
use mydia_http::auth::{AtLeast, EditorUser};
use mydia_http::{ApiError, AppState};
use regex::Regex;
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};

use crate::error::MetadataError;
use crate::options::SearchOptions;
use crate::service::Metadata;
use crate::types::{MediaKind, SearchResult};

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/release-match", post(match_release))
}

#[derive(OpenApi)]
#[openapi(paths(match_release))]
pub(crate) struct Doc;

/// Body of `POST /api/v1/metadata/release-match`.
#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct ReleaseMatchRequest {
    /// The release name.
    title: String,
    /// The type the user picked, which overrides the parser's guess.
    media_type: MediaKind,
}

/// What a release name stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseMatchOutcome {
    /// Exactly one title: `matches` holds it and it can be added as it is.
    Matched,
    /// Several titles: the user picks one of `matches`.
    Ambiguous,
    /// No title matches; the user searches by hand from `search_hint`.
    NoMatch,
    /// The name holds no title to search for.
    ParseFailed,
}

/// Answer of `POST /api/v1/metadata/release-match`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ReleaseMatch {
    pub outcome: ReleaseMatchOutcome,
    pub matches: Vec<SearchResult>,
    /// The release name without its tags, to open a manual search with.
    pub search_hint: String,
}

#[expect(clippy::expect_used, reason = "valid static regex literals")]
static HINT_NOISE: LazyLock<[Regex; 3]> = LazyLock::new(|| {
    [
        r"(?i-u)\b(720p|1080p|2160p|4k|WEB-?DL|BluRay|HDTV|x264|x265|HEVC|AAC|DTS)\b",
        r"(?i-u)\b(S\d{1,2}E\d{1,2})\b",
        r"(?-u)\b(\d{4})\b",
    ]
    .map(|pattern| Regex::new(pattern).expect("static pattern"))
});

/// `ReleaseAdd.extract_search_hint/1`.
#[must_use]
pub fn search_hint(release_title: &str) -> String {
    let mut hint = release_title.to_owned();
    for noise in HINT_NOISE.iter() {
        hint = noise.replace_all(&hint, "").into_owned();
    }
    hint.replace(['.', '-', '_'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl Metadata {
    /// `ReleaseAdd.add_release_to_library/4` up to the add: parses `title` as
    /// `media_type` and searches its metadata, keeping what `restrictions`
    /// allow. The outcome follows the hit count before that filter, so a
    /// release that was ambiguous stays ambiguous and a restricted account
    /// confirms the one survivor instead of having it linked for it.
    pub async fn match_release(
        &self,
        title: &str,
        media_type: MediaKind,
        restrictions: &Restrictions,
    ) -> Result<ReleaseMatch, MetadataError> {
        let answer = |outcome, matches| ReleaseMatch {
            outcome,
            matches,
            search_hint: search_hint(title),
        };
        let parsed = mydia_release_parser::parse(title);
        let Some(name) = parsed.title.filter(|name| !name.trim().is_empty()) else {
            return Ok(answer(ReleaseMatchOutcome::ParseFailed, Vec::new()));
        };
        let opts = SearchOptions {
            media_type: Some(media_type),
            year: parsed.year,
            ..SearchOptions::default()
        };
        let hits = self.search_uncached(&name, &opts).await?;
        let count = hits.len();
        let matches = self.filter_results(hits, restrictions).await;
        let outcome = match (count, matches.len()) {
            (_, 0) => ReleaseMatchOutcome::NoMatch,
            (1, 1) => ReleaseMatchOutcome::Matched,
            _ => ReleaseMatchOutcome::Ambiguous,
        };
        Ok(answer(outcome, matches))
    }
}

/// Finds the movie or show a release name stands for, before the release is
/// added to the library and downloaded from the search page.
#[utoipa::path(
    post,
    path = "/release-match",
    operation_id = "metadata_match_release",
    tag = "metadata",
    request_body = ReleaseMatchRequest,
    responses(
        (status = 200, description = "What the release name matched", body = ReleaseMatch),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Guest or readonly user, or missing CSRF header"),
        (status = 503, description = "The metadata relay failed")
    )
)]
pub(crate) async fn match_release(
    State(state): State<AppState>,
    AtLeast(principal): EditorUser,
    Json(body): Json<ReleaseMatchRequest>,
) -> Result<Json<ReleaseMatch>, ApiError> {
    Ok(Json(
        Metadata::from_state(&state)
            .match_release(&body.title, body.media_type, &principal.restrictions)
            .await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::search_hint;

    #[test]
    fn search_hint_drops_release_tags() {
        for (title, hint) in [
            (
                "Quiet.Harbor.2031.1080p.WEB-DL.x264-GRP",
                "Quiet Harbor GRP",
            ),
            ("Loud_Harbor S01E02 720p HDTV", "Loud Harbor"),
            ("2031", ""),
        ] {
            assert_eq!(search_hint(title), hint);
        }
    }
}

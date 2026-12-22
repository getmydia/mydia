//! Other titles around one title, under `/api/v1/metadata`: TMDB's
//! recommendations, the franchise a movie belongs to, and a person's
//! filmography. Ports `Mydia.Media.Recommendations`,
//! `Mydia.Media.Franchises` and the person popup's `enrich_titles/2`.

use std::cmp::Ordering;
use std::collections::HashSet;

use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use mydia_core::auth::{Principal, Restrictions};
use mydia_core::error::ErrorKind;
use mydia_http::auth::CurrentUser;
use mydia_http::{ApiError, AppState};
use mydia_library::Library;
use mydia_library::entities::media_items;
use serde::Serialize;
use serde_json::Value;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::api::{DiscoverItem, KindParams, enrich, kind_param, parse_ref};
use crate::error::MetadataError;
use crate::options::FetchOptions;
use crate::service::Metadata;
use crate::types::{
    Collection, CollectionPart, MediaKind, PersonCredit, Provider, Ref, SearchResult,
};

/// About one screen of scrolling past what a content column shows.
const RAIL_LIMIT: usize = 12;
/// An entry needs roughly this many votes before its own average outweighs
/// the mean of the set.
const MIN_VOTES: f64 = 50.0;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/recommendations/{ref}", get(recommendations))
        .route("/items/{id}/franchise", get(franchise))
        .route("/people/{id}", get(person))
}

#[derive(OpenApi)]
#[openapi(
    paths(recommendations, franchise, person),
    components(schemas(Franchise, FranchiseEntry, PersonDetails, PersonTitle))
)]
pub(crate) struct Doc;

/// The movies of a TMDB collection, in release order.
#[derive(Debug, Serialize, ToSchema)]
pub struct Franchise {
    pub name: Option<String>,
    pub owned_count: usize,
    pub total_count: usize,
    pub entries: Vec<FranchiseEntry>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FranchiseEntry {
    #[serde(flatten)]
    pub title: DiscoverItem,
    /// The movie the franchise was asked for.
    pub current: bool,
}

/// A person with the titles they appear in, best known first.
#[derive(Debug, Serialize, ToSchema)]
pub struct PersonDetails {
    pub tmdb_id: i64,
    pub name: String,
    pub biography: Option<String>,
    /// ISO 8601 date.
    pub birthday: Option<String>,
    pub place_of_birth: Option<String>,
    pub known_for_department: Option<String>,
    pub profile_path: Option<String>,
    pub movies: Vec<PersonTitle>,
    pub shows: Vec<PersonTitle>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PersonTitle {
    #[serde(flatten)]
    pub title: DiscoverItem,
    /// Every character played, joined with ` / `.
    pub character: Option<String>,
    pub episode_count: Option<i64>,
}

fn rating(result: &SearchResult) -> Option<(f64, f64)> {
    let votes = result.vote_count.filter(|v| *v > 0)?;
    #[expect(clippy::cast_precision_loss, reason = "a vote count is far below 2^52")]
    let votes = votes as f64;
    Some((result.vote_average?, votes))
}

/// `Recommendations.rank/1`: by Bayesian weighted rating, capped. An unrated
/// title scores the mean of the rated ones, and ties keep TMDB's order.
fn rank(mut results: Vec<SearchResult>) -> Vec<SearchResult> {
    let rated: Vec<f64> = results.iter().filter_map(rating).map(|(r, _)| r).collect();
    if !rated.is_empty() {
        #[expect(clippy::cast_precision_loss, reason = "a page of results")]
        let mean = rated.iter().sum::<f64>() / rated.len() as f64;
        let score = |result: &SearchResult| {
            rating(result).map_or(mean, |(average, votes)| {
                (votes * average + MIN_VOTES * mean) / (votes + MIN_VOTES)
            })
        };
        results.sort_by(|a, b| score(b).total_cmp(&score(a)));
    }
    results.truncate(RAIL_LIMIT);
    results
}

impl Metadata {
    /// `Recommendations.for_ref/4`: up to twelve titles, filtered for the
    /// viewer before they are ranked. Similar titles fill the places a
    /// restriction emptied. Nothing when TMDB does not know the title.
    async fn ranked_recommendations(
        &self,
        r: Ref,
        kind: MediaKind,
        restrictions: &Restrictions,
    ) -> Result<Vec<SearchResult>, MetadataError> {
        if r.provider != Provider::Tmdb {
            return Ok(Vec::new());
        }
        let pools = match self.fetch_recommendations(r.id, kind, None).await {
            Ok(pools) => pools,
            Err(MetadataError::NotFound(_)) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let recommended: HashSet<String> = pools
            .recommendations
            .iter()
            .map(|result| result.provider_id.clone())
            .collect();
        let offered = pools.recommendations.len();
        let allowed = self
            .filter_results(pools.recommendations, restrictions)
            .await;
        let refused_some = allowed.len() < offered;
        let mut rail = rank(allowed);
        if refused_some && rail.len() < RAIL_LIMIT {
            let mut seen = recommended;
            let similar = pools
                .similar
                .into_iter()
                .filter(|result| seen.insert(result.provider_id.clone()))
                .collect();
            rail.extend(rank(self.filter_results(similar, restrictions).await));
            rail.truncate(RAIL_LIMIT);
        }
        Ok(rail)
    }

    /// The TMDB collection of a library movie. The pointer stored in the
    /// movie's metadata is only a cache: without one, the movie's details
    /// supply it and it is written back.
    async fn collection_of(
        &self,
        library: &Library,
        item: &media_items::Model,
        tmdb_id: i64,
    ) -> Result<Option<Collection>, ApiError> {
        let stored = item
            .metadata
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|metadata| metadata.get("collection_id")?.as_i64());
        let collection_id = if let Some(id) = stored {
            id
        } else {
            let options = FetchOptions {
                media_type: Some(MediaKind::Movie),
                ..FetchOptions::default()
            };
            let details = match self.fetch(Ref::tmdb(tmdb_id), &options).await {
                Ok(details) => details,
                Err(MetadataError::NotFound(_)) => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            let Some(id) = details.collection_id else {
                return Ok(None);
            };
            library
                .store_franchise(item.clone(), id, details.collection_name.as_deref())
                .await?;
            id
        };
        match self.fetch_collection(collection_id, None).await {
            Ok(collection) => Ok(Some(collection)),
            Err(MetadataError::NotFound(_)) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

fn part_result(part: CollectionPart) -> SearchResult {
    let year = part
        .release_date
        .as_deref()
        .and_then(|date| date.get(..4)?.parse().ok());
    SearchResult {
        id: part.provider_id.parse().ok(),
        provider_id: part.provider_id,
        provider: Provider::Tmdb,
        media_type: MediaKind::Movie,
        title: part.title,
        name: None,
        original_title: part.original_title,
        original_name: None,
        year,
        release_date: part.release_date,
        first_air_date: None,
        poster_path: part.poster_path,
        backdrop_path: part.backdrop_path,
        imdb_id: None,
        overview: part.overview,
        popularity: None,
        vote_average: part.vote_average,
        vote_count: None,
        original_language: None,
        content_rating: None,
        genre_ids: Vec::new(),
        origin_country: Vec::new(),
    }
}

/// Undated movies come last.
fn by_release(a: &SearchResult, b: &SearchResult) -> Ordering {
    match (&a.release_date, &b.release_date) {
        (Some(a), Some(b)) => a.cmp(b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Up to twelve titles TMDB recommends for one, best rated first
///
/// Empty for a `tvdb:` ref: only TMDB recommends.
#[utoipa::path(
    get,
    path = "/recommendations/{ref}",
    operation_id = "metadata_list_recommendations",
    tag = "metadata",
    params(("ref" = String, Path, description = "Provider ref, `tmdb:<id>` or `tvdb:<id>`"), KindParams),
    responses(
        (status = 200, description = "Titles", body = Vec<DiscoverItem>),
        (status = 401, description = "Not signed in"),
        (status = 422, description = "Bad ref"),
        (status = 503, description = "The metadata relay failed")
    )
)]
async fn recommendations(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(r): Path<String>,
    Query(params): Query<KindParams>,
) -> Result<Json<Vec<DiscoverItem>>, ApiError> {
    let r = parse_ref(&r)?;
    let kind = kind_param(params.media_type.as_deref());
    let metadata = Metadata::from_state(&state);
    let results = metadata
        .ranked_recommendations(r, kind, &p.restrictions)
        .await?;
    // `enrich` filters again, and finds nothing more to refuse.
    Ok(Json(enrich(&state, &metadata, &p, kind, results).await?))
}

/// The franchise a library movie belongs to
///
/// `null` for a show, and for a movie in no franchise or alone in it.
#[utoipa::path(
    get,
    path = "/items/{id}/franchise",
    operation_id = "metadata_get_franchise",
    tag = "metadata",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "The franchise, or null", body = Option<Franchise>),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "No such item"),
        (status = 503, description = "The metadata relay failed")
    )
)]
async fn franchise(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<Option<Franchise>>, ApiError> {
    let not_found = || ApiError::new(ErrorKind::NotFound, "not_found", "Media item not found");
    let id = Uuid::parse_str(&id).map_err(|_| not_found())?;
    let library = Library::from_state(&state);
    let item = library.item_for(&p, id).await?;
    let Some(tmdb_id) = item
        .tmdb_id
        .map(i64::from)
        .filter(|_| item.r#type == "movie")
    else {
        return Ok(Json(None));
    };
    let metadata = Metadata::from_state(&state);
    let Some(collection) = metadata.collection_of(&library, &item, tmdb_id).await? else {
        return Ok(Json(None));
    };

    let current = tmdb_id.to_string();
    let mut parts: Vec<SearchResult> = collection
        .parts
        .into_iter()
        .map(part_result)
        .filter(|part| Ref::from_search_result(part).is_some())
        .collect();
    parts.sort_by(by_release);
    let titles = franchise_titles(&state, &metadata, &p, &current, parts).await?;
    // A franchise of one is the movie being looked at.
    if titles.len() < 2 {
        return Ok(Json(None));
    }
    Ok(Json(Some(Franchise {
        name: collection.name,
        owned_count: titles
            .iter()
            .filter(|title| title.library_item_id.is_some())
            .count(),
        total_count: titles.len(),
        entries: titles
            .into_iter()
            .map(|title| FranchiseEntry {
                current: title.result.provider_id == current,
                title,
            })
            .collect(),
    })))
}

/// The parts the viewer may see. The movie being viewed is one of them even
/// when the lookup that would confirm it fails.
async fn franchise_titles(
    state: &AppState,
    metadata: &Metadata,
    p: &Principal,
    current: &str,
    parts: Vec<SearchResult>,
) -> Result<Vec<DiscoverItem>, ApiError> {
    let viewed: Vec<SearchResult> = parts
        .iter()
        .filter(|part| part.provider_id == current)
        .cloned()
        .collect();
    let mut titles = enrich(state, metadata, p, MediaKind::Movie, parts).await?;
    if let Some(viewed) = viewed.into_iter().next()
        && !titles.iter().any(|t| t.result.provider_id == current)
    {
        let ids: Vec<i64> = viewed.provider_id.parse().into_iter().collect();
        let held = Library::from_state(state)
            .library_status(p, "movie", &ids, &[])
            .await?
            .into_iter()
            .next();
        titles.push(DiscoverItem {
            result: viewed,
            library_item_id: held.as_ref().map(|status| status.id),
            library_monitored: held.map(|status| status.monitored),
            ignored: false,
        });
        titles.sort_by(|a, b| by_release(&a.result, &b.result));
    }
    Ok(titles)
}

/// A TMDB person and the titles they appear in
///
/// Titles outside the caller's restrictions are left out.
#[utoipa::path(
    get,
    path = "/people/{id}",
    operation_id = "metadata_get_person",
    tag = "metadata",
    params(("id" = i64, Path, description = "TMDB person id")),
    responses(
        (status = 200, description = "The person", body = PersonDetails),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Unknown person"),
        (status = 503, description = "The metadata relay failed")
    )
)]
async fn person(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<i64>,
) -> Result<Json<PersonDetails>, ApiError> {
    let metadata = Metadata::from_state(&state);
    let person = metadata.fetch_person(id, None).await?;
    let movies = person_titles(
        &state,
        &metadata,
        &p,
        MediaKind::Movie,
        person.movie_credits,
    );
    let shows = person_titles(&state, &metadata, &p, MediaKind::TvShow, person.tv_credits);
    let (movies, shows) = tokio::try_join!(movies, shows)?;
    Ok(Json(PersonDetails {
        tmdb_id: person.tmdb_id,
        name: person.name,
        biography: person.biography,
        birthday: person.birthday,
        place_of_birth: person.place_of_birth,
        known_for_department: person.known_for_department,
        profile_path: person.profile_path,
        movies,
        shows,
    }))
}

async fn person_titles(
    state: &AppState,
    metadata: &Metadata,
    p: &Principal,
    kind: MediaKind,
    credits: Vec<PersonCredit>,
) -> Result<Vec<PersonTitle>, ApiError> {
    let results = credits.iter().map(PersonCredit::to_search_result).collect();
    let titles = enrich(state, metadata, p, kind, results).await?;
    // `enrich` keeps the order and only drops, so one pass pairs them up.
    let mut credits = credits.into_iter();
    Ok(titles
        .into_iter()
        .filter_map(|title| {
            let credit =
                credits.find(|credit| title.result.provider_id == credit.tmdb_id.to_string())?;
            Some(PersonTitle {
                title,
                character: credit.character,
                episode_count: credit.episode_count,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rated(id: i64, average: f64, votes: i64) -> SearchResult {
        SearchResult {
            vote_average: Some(average),
            vote_count: Some(votes),
            ..part_result(CollectionPart {
                provider_id: id.to_string(),
                title: Some(format!("Title {id}")),
                original_title: None,
                overview: None,
                release_date: None,
                poster_path: None,
                backdrop_path: None,
                vote_average: None,
            })
        }
    }

    fn order(results: Vec<SearchResult>) -> Vec<String> {
        rank(results).into_iter().map(|r| r.provider_id).collect()
    }

    #[test]
    fn a_perfect_score_from_a_few_voters_does_not_lead() {
        // The unrated title scores the mean, 7.67.
        assert_eq!(
            order(vec![
                rated(1, 10.0, 3),
                rated(2, 8.0, 9000),
                rated(3, 0.0, 0),
                rated(4, 5.0, 4000),
            ]),
            ["2", "1", "3", "4"]
        );
    }

    #[test]
    fn unrated_titles_keep_their_order_and_the_rail_is_capped() {
        let ids = order((1..=20).map(|id| rated(id, 0.0, 0)).collect());
        let expected: Vec<String> = (1..=12).map(|id| id.to_string()).collect();
        assert_eq!(ids, expected);
    }
}

//! The posters the providers have for a library item, for the detail page's
//! poster picker (`MydiaWeb.MediaLive.Show.PosterPicker`).

use std::cmp::Ordering;
use std::collections::HashSet;

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use mydia_http::auth::EditorUser;
use mydia_http::{ApiError, AppState};
use mydia_library::entities::media_items;
use serde::Serialize;
use utoipa::{OpenApi, ToSchema};

use crate::error::MetadataError;
use crate::item_actions::visible_item;
use crate::options::ImageOptions;
use crate::service::Metadata;
use crate::types::{ImageData, MediaKind, Provider, Ref};

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/items/{id}/posters", get(posters))
}

#[derive(OpenApi)]
#[openapi(
    paths(posters),
    components(schemas(ProviderPosters, ProviderPoster, PosterSource))
)]
pub(crate) struct Doc;

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = MetadataProviderPosters)]
pub(crate) struct ProviderPosters {
    posters: Vec<ProviderPoster>,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = MetadataProviderPoster)]
pub(crate) struct ProviderPoster {
    source: PosterSource,
    /// A TMDB path, or a full TVDB URL.
    path: String,
    /// The language of the text on it.
    language: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = MetadataPosterSource)]
pub(crate) enum PosterSource {
    Tmdb,
    Tvdb,
}

/// The posters TMDB and TVDB have for an item, the best rated first.
#[utoipa::path(
    get,
    path = "/items/{id}/posters",
    operation_id = "metadata_list_item_posters",
    tag = "metadata",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 200, description = "The posters; those of one provider when the other fails", body = ProviderPosters),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or hidden from the caller"),
        (status = 503, description = "No provider answered")
    )
)]
pub(crate) async fn posters(
    State(state): State<AppState>,
    user: EditorUser,
    Path(id): Path<String>,
) -> Result<Json<ProviderPosters>, ApiError> {
    let item = visible_item(&state, &user, &id).await?;
    let posters = Metadata::from_state(&state).item_posters(&item).await?;
    Ok(Json(ProviderPosters { posters }))
}

impl Metadata {
    async fn item_posters(
        &self,
        item: &media_items::Model,
    ) -> Result<Vec<ProviderPoster>, MetadataError> {
        let is_show = item.r#type == "tv_show";
        let opts = ImageOptions {
            media_type: Some(if is_show {
                MediaKind::TvShow
            } else {
                MediaKind::Movie
            }),
            ..ImageOptions::default()
        };
        let refs = [
            item.tmdb_id.map(|id| Ref::tmdb(id.into())),
            item.tvdb_id
                .filter(|_| is_show)
                .map(|id| Ref::tvdb(id.into())),
        ];
        let mut found: Vec<(PosterSource, ImageData)> = Vec::new();
        let mut failure = None;
        let mut answered = false;
        for r in refs.into_iter().flatten() {
            let source = match r.provider {
                Provider::Tmdb => PosterSource::Tmdb,
                Provider::Tvdb => PosterSource::Tvdb,
            };
            match self.fetch_images(r, &opts).await {
                Ok(images) => {
                    answered = true;
                    found.extend(images.posters.into_iter().map(|image| (source, image)));
                }
                Err(error) => {
                    tracing::warn!(item = %item.id.0, ?source, %error, "Could not list posters");
                    failure = Some(error);
                }
            }
        }
        if let (false, Some(error)) = (answered, failure) {
            return Err(MetadataError::Api(error.to_string()));
        }
        found.sort_by(|(_, a), (_, b)| best_first(a.vote_average, b.vote_average));
        let mut seen = HashSet::new();
        Ok(found
            .into_iter()
            .filter_map(|(source, image)| {
                let path = image.file_path.filter(|path| !path.is_empty())?;
                seen.insert(path.clone()).then_some(ProviderPoster {
                    source,
                    path,
                    language: image.language,
                })
            })
            .collect())
    }
}

fn best_first(a: Option<f64>, b: Option<f64>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => b.total_cmp(&a),
        (a, b) => b.is_some().cmp(&a.is_some()),
    }
}

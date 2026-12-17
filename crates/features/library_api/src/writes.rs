//! Metadata resolution for `addMovie`/`addTvShow`
//! (`Mydia.Media.Add.resolve_attrs/4` + `build_media_item_attrs/3`).

use mydia_http::AppState;
use mydia_library::add::AddMediaInput;
use mydia_library::hooks::LibraryPathDirectory;
use mydia_metadata::{
    FetchOptions, MediaKind, MediaMetadata, Metadata, Provider, Ref, SearchOptions,
    default_append_to_response,
};
use uuid::Uuid;

/// Inputs from the GraphQL mutation that do not come from metadata.
#[derive(Debug, Clone)]
pub(crate) struct AddBase {
    pub quality_profile_id: Option<Uuid>,
    pub library_path_id: Option<Uuid>,
    pub monitored: bool,
    pub monitor_new_seasons: Option<String>,
    pub actor_type: String,
    pub actor_id: String,
}

fn extract_year(meta: &MediaMetadata) -> Option<i32> {
    meta.year.or_else(|| {
        [meta.release_date.as_deref(), meta.first_air_date.as_deref()]
            .into_iter()
            .flatten()
            .find_map(|date| date.get(..4)?.parse::<i32>().ok())
    })
}

fn xref_tvdb(meta: &MediaMetadata) -> Option<i32> {
    meta.external_ids
        .as_ref()
        .and_then(|ids| ids.tvdb)
        .and_then(|id| i32::try_from(id).ok())
        .filter(|id| *id > 0)
}

fn fetch_options(kind: MediaKind) -> FetchOptions {
    FetchOptions {
        media_type: Some(kind),
        append_to_response: Some(default_append_to_response(kind)),
        ..FetchOptions::default()
    }
}

#[allow(
    clippy::similar_names,
    reason = "TMDB and TVDB provider ids are distinct"
)]
fn attrs_from(
    meta: &MediaMetadata,
    media_type: &str,
    tmdb_id: Option<i32>,
    tvdb_id: Option<i32>,
    metadata_source: Option<String>,
    base: &AddBase,
) -> AddMediaInput {
    let imdb_id = meta
        .imdb_id
        .clone()
        .or_else(|| meta.external_ids.as_ref().and_then(|ids| ids.imdb.clone()))
        .filter(|s| !s.is_empty());
    AddMediaInput {
        media_type: media_type.to_owned(),
        title: meta.title.clone().unwrap_or_default(),
        original_title: meta.original_title.clone(),
        year: extract_year(meta),
        tmdb_id,
        tvdb_id,
        imdb_id,
        metadata_json: serde_json::to_string(meta).ok(),
        metadata_source,
        monitored: base.monitored,
        quality_profile_id: base.quality_profile_id,
        library_path_id: base.library_path_id,
        monitor_new_seasons: base.monitor_new_seasons.clone(),
        episodes: Vec::new(),
        actor_type: base.actor_type.clone(),
        actor_id: base.actor_id.clone(),
    }
}

/// `Settings.derive_tv_metadata_source/0` from the library path hook:
/// series/mixed libraries' `tv_metadata_source` values, unique; none means
/// `tvdb`, one value wins, conflicting values mean `None`.
async fn derive_tv_metadata_source(state: &AppState) -> Option<String> {
    let Some(dir) = state.services.get::<dyn LibraryPathDirectory>() else {
        return Some("tvdb".to_owned());
    };
    let Ok(paths) = dir.list().await else {
        return Some("tvdb".to_owned());
    };
    let mut sources: Vec<String> = paths
        .into_iter()
        .filter(|p| matches!(p.r#type.as_str(), "series" | "mixed"))
        .filter_map(|p| p.tv_metadata_source)
        .collect();
    sources.sort();
    sources.dedup();
    match sources.len() {
        0 => Some("tvdb".to_owned()),
        1 => Some(sources.remove(0)),
        _ => None,
    }
}

/// `Add.lookup_and_add_tvdb_id/2`: the first TVDB title/year search hit's id.
async fn lookup_tvdb_id(metadata: &Metadata, title: &str, year: Option<i32>) -> Option<i32> {
    let results = metadata
        .search(
            title,
            &SearchOptions {
                media_type: Some(MediaKind::TvShow),
                year,
                provider: Some(Provider::Tvdb),
                ..SearchOptions::default()
            },
        )
        .await
        .ok()?;
    let first = results.first()?;
    let id = first.provider_id.parse::<i32>().ok().filter(|id| *id > 0)?;
    Some(id)
}

async fn fetch_tvdb_metadata(metadata: &Metadata, tvdb_id: i32) -> Option<MediaMetadata> {
    metadata
        .fetch_by_ref(
            Ref::tvdb(i64::from(tvdb_id)),
            &fetch_options(MediaKind::TvShow),
        )
        .await
        .ok()
}

/// `Add.resolve_tvdb_metadata/2`: TMDB's exact cross-reference first, then
/// a TVDB title/year search.
async fn resolve_tvdb_metadata(
    metadata: &Metadata,
    tmdb_metadata: &MediaMetadata,
) -> Option<(MediaMetadata, i32)> {
    let tvdb_id = if let Some(id) = xref_tvdb(tmdb_metadata) {
        id
    } else {
        let title = tmdb_metadata.title.as_deref()?;
        lookup_tvdb_id(metadata, title, tmdb_metadata.year).await?
    };
    let fetched = fetch_tvdb_metadata(metadata, tvdb_id).await?;
    Some((fetched, tvdb_id))
}

/// `Add.from_provider/5` for a movie: TMDB metadata, `metadata_source` nil.
pub(crate) async fn resolve_movie(
    state: &AppState,
    tmdb_id: i32,
    base: &AddBase,
) -> Result<AddMediaInput, ()> {
    let metadata = Metadata::from_state(state);
    let meta = metadata
        .fetch_by_ref(
            Ref::tmdb(i64::from(tmdb_id)),
            &fetch_options(MediaKind::Movie),
        )
        .await
        .map_err(|_| ())?;
    let library = mydia_library::Library::from_state(state);
    let mut out = attrs_from(&meta, "movie", Some(tmdb_id), None, None, base);
    if base.library_path_id.is_none()
        && let Some(collection_id) = meta.collection_id
    {
        let lookup = async {
            let (part_ids, name) = match metadata.fetch_collection(collection_id, None).await {
                Ok(collection) => {
                    let ids = collection
                        .parts
                        .iter()
                        .filter_map(|part| part.provider_id.parse::<i32>().ok())
                        .filter(|id| *id != tmdb_id)
                        .collect();
                    (ids, collection.name)
                }
                Err(error) => {
                    tracing::warn!(
                        collection_id = collection_id,
                        %error,
                        "Franchise library lookup failed for collection"
                    );
                    (Vec::new(), meta.collection_name.clone())
                }
            };
            match library
                .franchise_library(tmdb_id, collection_id, name.as_deref(), &part_ids)
                .await
            {
                Ok(id) => id,
                Err(error) => {
                    tracing::warn!(
                        collection_id = collection_id,
                        %error,
                        "Franchise library vote failed"
                    );
                    None
                }
            }
        };
        if let Ok(Some(id)) = tokio::time::timeout(std::time::Duration::from_secs(3), lookup).await
        {
            out.library_path_id = Some(id);
        }
    }
    Ok(out)
}

/// `Add.from_provider/5` for a TV show, by TVDB id or TMDB id (TVDB wins).
#[allow(
    clippy::similar_names,
    reason = "TMDB and TVDB provider ids are distinct"
)]
pub(crate) async fn resolve_tv_show(
    state: &AppState,
    tvdb_id: Option<i32>,
    tmdb_id: Option<i32>,
    base: &AddBase,
) -> Result<AddMediaInput, ()> {
    let metadata = Metadata::from_state(state);
    if let Some(id) = tvdb_id {
        let meta = fetch_tvdb_metadata(&metadata, id).await.ok_or(())?;
        return Ok(attrs_from(
            &meta,
            "tv_show",
            None,
            Some(id),
            Some("tvdb".to_owned()),
            base,
        ));
    }
    let tmdb_id = tmdb_id.ok_or(())?;
    let fetched = metadata
        .fetch_by_ref(
            Ref::tmdb(i64::from(tmdb_id)),
            &fetch_options(MediaKind::TvShow),
        )
        .await
        .map_err(|_| ())?;
    let derived = derive_tv_metadata_source(state).await;
    let primary = derived.as_deref().unwrap_or("tvdb");
    if primary == "tmdb" {
        let explicit_tvdb = if xref_tvdb(&fetched).is_some() {
            None
        } else {
            let title = fetched.title.as_deref().unwrap_or_default();
            lookup_tvdb_id(&metadata, title, fetched.year).await
        };
        return Ok(attrs_from(
            &fetched,
            "tv_show",
            Some(tmdb_id),
            explicit_tvdb,
            derived,
            base,
        ));
    }
    if let Some((tvdb_meta, id)) = resolve_tvdb_metadata(&metadata, &fetched).await {
        return Ok(attrs_from(
            &tvdb_meta,
            "tv_show",
            Some(tmdb_id),
            Some(id),
            derived,
            base,
        ));
    }
    // TVDB could not provide it: TMDB content with whatever TVDB id a
    // title search found (falling back to the cross-reference the library
    // fills from `metadata.external_ids`).
    let explicit_tvdb = if xref_tvdb(&fetched).is_some() {
        None
    } else {
        let title = fetched.title.as_deref().unwrap_or_default();
        lookup_tvdb_id(&metadata, title, fetched.year).await
    };
    Ok(attrs_from(
        &fetched,
        "tv_show",
        Some(tmdb_id),
        explicit_tvdb,
        derived,
        base,
    ))
}

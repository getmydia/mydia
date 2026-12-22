//! Metadata resolution for `addMovie`/`addTvShow`
//! (`Mydia.Media.Add.resolve_attrs/4` + `build_media_item_attrs/3`), through
//! the metadata slice's shared add resolution.

use mydia_http::AppState;
use mydia_library::Library;
use mydia_library::add::AddMediaInput;
use mydia_metadata::add::{ResolveOptions, ResolvedAttrs, resolve_attrs};
use mydia_metadata::lookup::MetadataLookupImpl;
use mydia_metadata::{MediaKind, Metadata, Ref};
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

#[allow(
    clippy::similar_names,
    reason = "TMDB and TVDB provider ids are distinct"
)]
fn attrs_from(resolved: &ResolvedAttrs, media_type: &str, base: &AddBase) -> AddMediaInput {
    let metadata_source = resolved.metadata_source.clone();
    AddMediaInput {
        media_type: media_type.to_owned(),
        title: resolved.metadata.title.clone(),
        original_title: resolved.metadata.original_title.clone(),
        year: resolved.metadata.year,
        tmdb_id: resolved.tmdb_id,
        tvdb_id: resolved.tvdb_id,
        imdb_id: resolved.metadata.imdb_id.clone().filter(|s| !s.is_empty()),
        metadata_json: resolved.metadata_json().map(str::to_owned),
        metadata_source,
        monitored: base.monitored,
        quality_profile_id: base.quality_profile_id,
        library_path_id: resolved.library_path_id,
        monitor_new_seasons: base.monitor_new_seasons.clone(),
        episodes: Vec::new(),
        actor_type: base.actor_type.clone(),
        actor_id: base.actor_id.clone(),
    }
}

fn lookup_for(state: &AppState) -> (MetadataLookupImpl, Library) {
    let metadata = Metadata::from_state(state);
    let library = Library::from_state(state);
    (MetadataLookupImpl::new(metadata, library.clone()), library)
}

/// `Add.from_provider/5` for a movie: TMDB metadata, `metadata_source` nil,
/// and the franchise library when none was chosen.
pub(crate) async fn resolve_movie(
    state: &AppState,
    tmdb_id: i32,
    base: &AddBase,
) -> Result<AddMediaInput, ()> {
    let (lookup, library) = lookup_for(state);
    let resolved = resolve_attrs(
        &lookup,
        &library,
        Some(Ref::tmdb(i64::from(tmdb_id))),
        MediaKind::Movie,
        &ResolveOptions {
            library_path_id: base.library_path_id,
            fetch_episodes: false,
            lookup_franchise: true,
        },
    )
    .await
    .map_err(|_| ())?;
    Ok(attrs_from(&resolved, "movie", base))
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
    let reference = match (tvdb_id, tmdb_id) {
        (Some(id), _) => Ref::tvdb(i64::from(id)),
        (None, Some(id)) => Ref::tmdb(i64::from(id)),
        (None, None) => return Err(()),
    };
    let (lookup, library) = lookup_for(state);
    let resolved = resolve_attrs(
        &lookup,
        &library,
        Some(reference),
        MediaKind::TvShow,
        &ResolveOptions {
            library_path_id: base.library_path_id,
            fetch_episodes: false,
            lookup_franchise: true,
        },
    )
    .await
    .map_err(|_| ())?;
    Ok(attrs_from(&resolved, "tv_show", base))
}

//! `Mydia.Media.Add.resolve_attrs/4`: the one metadata resolution every add
//! path shares (library add, plugin `media:add`, request approval, request
//! poster backfill and import lists).
//!
//! It fetches the reference's provider metadata (uncached, as `Media.Add`),
//! picks the primary provider for a TMDB show from the libraries'
//! `tv_metadata_source` (TVDB's richer metadata, resolved by TMDB's
//! cross-reference or a TVDB title/year search, when the source is TVDB or the
//! libraries disagree), resolves the TVDB id for dedup and future matching, and
//! places a movie with no explicit library beside its TMDB franchise.

use std::time::Duration;

use mydia_library::Library;
use mydia_library::hooks::{MetadataLookup, ProviderMetadata};
use serde_json::Value;
use uuid::Uuid;

use crate::types::{MediaKind, MediaMetadata, Provider, Ref};

/// The longest the franchise-library lookup may take, matching Elixir's
/// `FranchiseLibrary` deadline.
const FRANCHISE_LOOKUP_TIMEOUT: Duration = Duration::from_secs(3);

/// Differences from `Media.Add.resolve_attrs/4` to apply.
#[derive(Debug, Clone, Default)]
pub struct ResolveOptions {
    /// The target library the caller already chose. When `None`, a movie's
    /// TMDB franchise is asked for one.
    pub library_path_id: Option<Uuid>,
    /// Fetch a TV show's episode list with the primary provider's metadata.
    pub fetch_episodes: bool,
    /// Ask the franchise library when no library was chosen (off for the
    /// request poster lookup, which only wants artwork).
    pub lookup_franchise: bool,
}

/// Why [`resolve_attrs`] could not resolve a reference.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    /// No provider id was supplied (`resolve_attrs(nil, ...)`).
    #[error("no_provider_id")]
    NoProviderId,
    /// There is no TVDB movie catalog (`{:tvdb, _}` for a movie).
    #[error("tvdb_ref_for_movie")]
    TvdbRefForMovie,
    /// The primary metadata fetch failed.
    #[error("{0}")]
    Metadata(String),
}

/// The attributes `Media.Add.resolve_attrs/4` produces for a title.
#[derive(Debug, Clone)]
pub struct ResolvedAttrs {
    /// The primary provider's metadata (TVDB's for a TVDB-primary show).
    pub metadata: ProviderMetadata,
    pub media_type: MediaKind,
    /// The TMDB id to persist on the item.
    pub tmdb_id: Option<i32>,
    /// The TVDB id to persist on the item.
    pub tvdb_id: Option<i32>,
    /// `"tvdb"`, `"tmdb"` or `None` for a TV show; `None` for a movie.
    pub metadata_source: Option<String>,
    /// The chosen library, or the movie's franchise library when none was
    /// chosen and one was found.
    pub library_path_id: Option<Uuid>,
}

impl ResolvedAttrs {
    /// The serialized primary metadata (`media_items.metadata`).
    pub fn metadata_json(&self) -> Option<&str> {
        self.metadata.metadata_json.as_deref()
    }

    /// The primary metadata parsed into [`MediaMetadata`].
    pub fn media_metadata(&self) -> Option<MediaMetadata> {
        self.metadata.metadata_json.as_deref().and_then(|raw| {
            serde_json::from_str(raw)
                .map_err(|error| {
                    tracing::debug!(%error, "Could not parse resolved metadata JSON");
                })
                .ok()
        })
    }

    /// The primary provider ref (`resolved.metadata.provider_type/provider_id`).
    pub fn reference(&self) -> Option<Ref> {
        let provider = Provider::parse(&self.metadata.provider_type)?;
        let id = self.metadata.provider_id;
        (id > 0).then_some(Ref { provider, id })
    }

    /// The primary metadata's `poster_path`.
    pub fn poster_path(&self) -> Option<String> {
        value_field(self.metadata.metadata_json.as_deref(), "poster_path")
            .and_then(|value| value.as_str().map(str::to_owned))
            .filter(|path| !path.is_empty())
    }

    /// The primary metadata's `content_rating`.
    pub fn content_rating(&self) -> Option<String> {
        value_field(self.metadata.metadata_json.as_deref(), "content_rating")
            .and_then(|value| value.as_str().map(str::to_owned))
            .filter(|rating| !rating.trim().is_empty())
    }
}

fn metadata_value(meta: &ProviderMetadata) -> Option<Value> {
    serde_json::from_str(meta.metadata_json.as_deref()?).ok()
}

fn value_field(metadata_json: Option<&str>, key: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(metadata_json?).ok()?;
    value.get(key).cloned()
}

fn collection_field(meta: &ProviderMetadata, key: &str) -> Option<Value> {
    metadata_value(meta)?.get(key).cloned()
}

fn positive_i32(value: Option<Value>) -> Option<i32> {
    let id = value?.as_i64()?;
    i32::try_from(id).ok().filter(|id| *id > 0)
}

/// `Media.Add.resolve_attrs/4`.
///
/// A `None` reference is `no_provider_id`; a TVDB reference for a movie is
/// `tvdb_ref_for_movie`. Movies always fetch TMDB. A TVDB reference fetches
/// TVDB directly; a TMDB show keeps TMDB's metadata when the libraries'
/// derived source is TMDB, and otherwise uses TVDB's metadata resolved through
/// TMDB's `external_ids` cross-reference, falling back to a TVDB title/year
/// search, and to TMDB's metadata when TVDB cannot provide the show.
#[allow(
    clippy::similar_names,
    reason = "TMDB and TVDB provider ids are distinct"
)]
pub async fn resolve_attrs(
    lookup: &dyn MetadataLookup,
    library: &Library,
    reference: Option<Ref>,
    media_type: MediaKind,
    opts: &ResolveOptions,
) -> Result<ResolvedAttrs, ResolveError> {
    let reference = reference.ok_or(ResolveError::NoProviderId)?;
    match (media_type, reference.provider) {
        (MediaKind::Movie, Provider::Tmdb) => resolve_movie(lookup, library, reference, opts).await,
        (MediaKind::Movie, Provider::Tvdb) => Err(ResolveError::TvdbRefForMovie),
        (MediaKind::TvShow, Provider::Tvdb) => resolve_tv_from_tvdb(lookup, reference, opts).await,
        (MediaKind::TvShow, Provider::Tmdb) => {
            resolve_tv_from_tmdb(lookup, library, reference, opts).await
        }
    }
}

async fn fetch(
    lookup: &dyn MetadataLookup,
    reference: Ref,
    media_type: MediaKind,
    fetch_episodes: bool,
) -> Result<ProviderMetadata, ResolveError> {
    lookup
        .fetch_add_metadata(
            reference.provider.as_str(),
            reference.id,
            media_type.as_str(),
            fetch_episodes,
        )
        .await
        .map_err(|error| ResolveError::Metadata(error.to_string()))
}

async fn resolve_movie(
    lookup: &dyn MetadataLookup,
    library: &Library,
    reference: Ref,
    opts: &ResolveOptions,
) -> Result<ResolvedAttrs, ResolveError> {
    let metadata = fetch(lookup, reference, MediaKind::Movie, false).await?;
    let tmdb_id = i32::try_from(reference.id).ok().filter(|id| *id > 0);
    let mut library_path_id = opts.library_path_id;
    if library_path_id.is_none()
        && opts.lookup_franchise
        && let Some(id) = tmdb_id
    {
        library_path_id = franchise_library(lookup, library, id, &metadata).await;
    }
    Ok(ResolvedAttrs {
        metadata,
        media_type: MediaKind::Movie,
        tmdb_id,
        tvdb_id: None,
        metadata_source: None,
        library_path_id,
    })
}

async fn resolve_tv_from_tvdb(
    lookup: &dyn MetadataLookup,
    reference: Ref,
    opts: &ResolveOptions,
) -> Result<ResolvedAttrs, ResolveError> {
    let metadata = fetch(lookup, reference, MediaKind::TvShow, opts.fetch_episodes).await?;
    let tvdb_id = i32::try_from(reference.id).ok().filter(|id| *id > 0);
    Ok(ResolvedAttrs {
        metadata,
        media_type: MediaKind::TvShow,
        tmdb_id: None,
        tvdb_id,
        metadata_source: Some("tvdb".to_owned()),
        library_path_id: opts.library_path_id,
    })
}

#[allow(
    clippy::similar_names,
    clippy::too_many_lines,
    reason = "the TMDB show resolution mirrors Add.resolve_attrs/4's provider choice and fallback"
)]
async fn resolve_tv_from_tmdb(
    lookup: &dyn MetadataLookup,
    library: &Library,
    reference: Ref,
    opts: &ResolveOptions,
) -> Result<ResolvedAttrs, ResolveError> {
    let tmdb_id = i32::try_from(reference.id).ok().filter(|id| *id > 0);
    let derived = library.derive_tv_metadata_source().await;
    let primary_provider = derived.as_deref().unwrap_or("tvdb");

    if primary_provider == "tmdb" {
        let metadata = fetch(lookup, reference, MediaKind::TvShow, opts.fetch_episodes).await?;
        let explicit_tvdb = if cross_referenced_tvdb(&metadata).is_some() {
            None
        } else {
            search_tvdb_id(lookup, &metadata.title, metadata.year).await
        };
        return Ok(ResolvedAttrs {
            metadata,
            media_type: MediaKind::TvShow,
            tmdb_id,
            tvdb_id: explicit_tvdb,
            metadata_source: derived,
            library_path_id: opts.library_path_id,
        });
    }

    let initial = fetch(lookup, reference, MediaKind::TvShow, false).await?;
    let candidate = match cross_referenced_tvdb(&initial) {
        Some(id) => Some(id),
        None => search_tvdb_id(lookup, &initial.title, initial.year).await,
    };
    if let Some(tvdb_id) = candidate
        && let Ok(metadata) = fetch(
            lookup,
            Ref::tvdb(i64::from(tvdb_id)),
            MediaKind::TvShow,
            opts.fetch_episodes,
        )
        .await
    {
        return Ok(ResolvedAttrs {
            metadata,
            media_type: MediaKind::TvShow,
            tmdb_id,
            tvdb_id: Some(tvdb_id),
            metadata_source: derived,
            library_path_id: opts.library_path_id,
        });
    }

    // TVDB could not provide it: TMDB content, fetching its episodes for an
    // inline add that has not fetched them yet, with a TVDB id from the
    // search (or the cross-reference the library fills from `metadata`).
    let metadata = if opts.fetch_episodes && initial.episodes.is_empty() {
        match fetch(lookup, reference, MediaKind::TvShow, true).await {
            Ok(fetched) => fetched,
            Err(error) => {
                tracing::warn!(%error, "Could not fetch TMDB episodes for a TV show; keeping details");
                initial
            }
        }
    } else {
        initial
    };
    let explicit_tvdb = if cross_referenced_tvdb(&metadata).is_some() {
        None
    } else {
        candidate
    };
    Ok(ResolvedAttrs {
        metadata,
        media_type: MediaKind::TvShow,
        tmdb_id,
        tvdb_id: explicit_tvdb,
        metadata_source: derived,
        library_path_id: opts.library_path_id,
    })
}

fn cross_referenced_tvdb(meta: &ProviderMetadata) -> Option<i32> {
    meta.tvdb_id.filter(|id| *id > 0)
}

/// `Add.resolve_tvdb_metadata/2`: a TMDB show's TVDB metadata through
/// TMDB's `external_ids.tvdb` cross-reference first and otherwise a TVDB
/// title/year search; `None` when TVDB cannot provide the show.
pub(crate) async fn resolve_tvdb_metadata(
    lookup: &dyn MetadataLookup,
    tmdb: &MediaMetadata,
) -> Option<MediaMetadata> {
    let tvdb_id = match cross_referenced_tvdb_from_metadata(tmdb) {
        Some(id) => Some(id),
        None => search_tvdb_id(lookup, tmdb.title.as_deref().unwrap_or_default(), tmdb.year).await,
    }?;
    let fetched = fetch(
        lookup,
        Ref::tvdb(i64::from(tvdb_id)),
        MediaKind::TvShow,
        false,
    )
    .await
    .ok()?;
    serde_json::from_str(fetched.metadata_json.as_deref()?).ok()
}

fn cross_referenced_tvdb_from_metadata(meta: &MediaMetadata) -> Option<i32> {
    let id = meta.external_ids.as_ref()?.tvdb?;
    i32::try_from(id).ok().filter(|id| *id > 0)
}

/// `Add.lookup_and_add_tvdb_id/2`: the first TVDB title/year search hit's id.
async fn search_tvdb_id(
    lookup: &dyn MetadataLookup,
    title: &str,
    year: Option<i32>,
) -> Option<i32> {
    let title = title.trim();
    if title.is_empty() {
        return None;
    }
    let results = lookup
        .search_add("tvdb", MediaKind::TvShow.as_str(), title, year)
        .await
        .ok()?;
    let first = results.first()?;
    first.provider_id.parse::<i32>().ok().filter(|id| *id > 0)
}

/// `Add.put_franchise_library/4`: the library most of a movie's TMDB
/// collection already lives in. Every failure is swallowed into `None`, since
/// an add must never fail because of this lookup.
#[allow(
    clippy::similar_names,
    reason = "the collection's TMDB id and the movie's TMDB id are distinct"
)]
async fn franchise_library(
    lookup: &dyn MetadataLookup,
    library: &Library,
    tmdb_id: i32,
    metadata: &ProviderMetadata,
) -> Option<Uuid> {
    let collection_id = positive_i32(collection_field(metadata, "collection_id"))?;
    let collection_i64 = i64::from(collection_id);
    let fallback_name = collection_field(metadata, "collection_name")
        .and_then(|value| value.as_str().map(str::to_owned));
    let lookup_future = async {
        let (part_ids, name) = match lookup.collection_parts(collection_i64).await {
            Ok(Some(collection)) => (
                collection
                    .part_tmdb_ids
                    .into_iter()
                    .filter(|id| *id != tmdb_id)
                    .collect(),
                collection.name.or(fallback_name),
            ),
            Ok(None) => (Vec::new(), fallback_name),
            Err(error) => {
                tracing::warn!(
                    collection_id,
                    %error,
                    "Franchise library lookup failed for collection"
                );
                (Vec::new(), fallback_name)
            }
        };
        match library
            .franchise_library(tmdb_id, collection_i64, name.as_deref(), &part_ids)
            .await
        {
            Ok(id) => id,
            Err(error) => {
                tracing::warn!(collection_id, %error, "Franchise library vote failed");
                None
            }
        }
    };
    if let Ok(id) = tokio::time::timeout(FRANCHISE_LOOKUP_TIMEOUT, lookup_future).await {
        id
    } else {
        tracing::warn!(
            collection_id,
            "Franchise library lookup timed out for collection"
        );
        None
    }
}

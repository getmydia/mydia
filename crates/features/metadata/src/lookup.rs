//! The `mydia_library::hooks::MetadataLookup` implementation provided by the
//! metadata slice: provider metadata fetching (`Metadata.fetch_by_ref/3`,
//! including TV seasons) and candidate matching (`BatchMatcher`).

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::NaiveDate;
use mydia_core::auth::Restrictions;
use mydia_library::Library;
use mydia_library::hooks::{
    CandidateMatchOutcome, LibraryPathData, MetadataFetchError, MetadataLookup, ProviderCollection,
    ProviderEpisode, ProviderMetadata, ProviderSearchResult,
};
use mydia_library::scan::OutstandingCandidate;

use crate::error::MetadataError;
use crate::matcher::{
    BatchMatcher, MetadataMatcher, outcome_for_candidate, tv_provider_for_library,
};
use crate::options::{FetchOptions, SearchOptions, SeasonOptions};
use crate::service::{Metadata, default_append_to_response};
use crate::types::{MediaKind, MediaMetadata, Provider, Ref, SearchResult, SeasonData};

/// Implements [`MetadataLookup`] over [`Metadata`] and a [`Library`] for
/// local-item matching.
#[derive(Clone)]
pub struct MetadataLookupImpl {
    metadata: Metadata,
    batch: BatchMatcher,
}

impl MetadataLookupImpl {
    pub fn new(metadata: Metadata, library: Library) -> Self {
        let batch = BatchMatcher::new(MetadataMatcher::new(metadata.clone(), library));
        Self { metadata, batch }
    }

    async fn season_episodes(
        &self,
        reference: Ref,
        provider_type: &str,
        provider_id: i64,
        meta: &MediaMetadata,
    ) -> Vec<ProviderEpisode> {
        let original_language = meta.original_language.clone();
        let mut episodes = Vec::new();
        for (season_number, tvdb_season_id) in seasons_from_metadata(meta) {
            let season_opts = SeasonOptions {
                language: None,
                tvdb_season_id,
                original_language: original_language.clone(),
            };
            match self
                .metadata
                .fetch_season(reference, season_number, &season_opts)
                .await
            {
                Ok(season) => episodes.extend(season_episodes(&season, season_number)),
                Err(error) => tracing::warn!(
                    provider = provider_type,
                    provider_id,
                    season = season_number,
                    %error,
                    "Failed to fetch season data"
                ),
            }
        }
        episodes
    }
}

fn map_error(error: MetadataError) -> MetadataFetchError {
    match error {
        MetadataError::NotFound(_) => MetadataFetchError::NotFound,
        MetadataError::InvalidRequest(message) | MetadataError::InvalidConfig(message) => {
            MetadataFetchError::Invalid(message)
        }
        other => MetadataFetchError::Unavailable(other.to_string()),
    }
}

fn year_from_date(value: Option<&str>) -> Option<i32> {
    value?.get(..4)?.parse::<i32>().ok()
}

fn parse_i32(value: i64) -> Option<i32> {
    i32::try_from(value).ok()
}

fn seasons_from_metadata(meta: &MediaMetadata) -> Vec<(i64, Option<i64>)> {
    if let Some(seasons) = &meta.seasons {
        let list: Vec<(i64, Option<i64>)> = seasons
            .iter()
            .filter_map(|s| {
                let number = s.season_number?;
                Some((number, s.tvdb_season_id))
            })
            .collect();
        if !list.is_empty() {
            return list;
        }
    }
    if let Some(count) = meta.number_of_seasons.filter(|n| *n > 0) {
        return (1..=count).map(|n| (n, None)).collect();
    }
    Vec::new()
}

fn season_episodes(season_data: &SeasonData, season_number: i64) -> Vec<ProviderEpisode> {
    season_data
        .episodes
        .iter()
        .filter_map(|episode| {
            let season = episode
                .season_number
                .and_then(parse_i32)
                .or_else(|| parse_i32(season_number))?;
            let number = episode.episode_number.and_then(parse_i32)?;
            let air_date = episode
                .air_date
                .as_deref()
                .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
            let metadata_json = serde_json::to_string(episode).ok();
            Some(ProviderEpisode {
                season_number: season,
                episode_number: number,
                title: episode.name.clone(),
                air_date,
                absolute_number: episode.absolute_number.and_then(parse_i32),
                provider_episode_id: episode.provider_episode_id.clone(),
                metadata_json,
            })
        })
        .collect()
}

fn search_hit(result: SearchResult) -> ProviderSearchResult {
    ProviderSearchResult {
        provider_id: result.provider_id,
        provider: result.provider.as_str().to_owned(),
        media_type: result.media_type.as_str().to_owned(),
        title: result.title.or(result.name),
        year: result.year,
        poster_path: result.poster_path,
    }
}

#[allow(
    clippy::similar_names,
    reason = "TMDB and TVDB provider ids are distinct"
)]
fn provider_metadata(
    meta: &MediaMetadata,
    provider: Provider,
    provider_id: i64,
    kind: MediaKind,
    episodes: Vec<ProviderEpisode>,
) -> ProviderMetadata {
    let external = meta.external_ids.as_ref();
    let primary = parse_i32(provider_id);
    let tmdb_id = match provider {
        Provider::Tmdb => primary,
        Provider::Tvdb => external.and_then(|e| e.tmdb).and_then(parse_i32),
    };
    let tvdb_id = match provider {
        Provider::Tvdb => primary.or_else(|| external.and_then(|e| e.tvdb).and_then(parse_i32)),
        Provider::Tmdb => external.and_then(|e| e.tvdb).and_then(parse_i32),
    };
    let imdb_id = meta
        .imdb_id
        .clone()
        .or_else(|| external.and_then(|e| e.imdb.clone()))
        .filter(|s| !s.is_empty());
    let year = meta.year.or_else(|| {
        year_from_date(meta.release_date.as_deref())
            .or_else(|| year_from_date(meta.first_air_date.as_deref()))
    });
    let metadata_json = serde_json::to_string(meta).ok();
    ProviderMetadata {
        provider_type: provider.as_str().to_owned(),
        provider_id,
        media_type: kind.as_str().to_owned(),
        title: meta.title.clone().unwrap_or_default(),
        original_title: meta.original_title.clone(),
        year,
        tmdb_id,
        tvdb_id,
        imdb_id,
        metadata_json,
        episodes,
    }
}

#[async_trait]
impl MetadataLookup for MetadataLookupImpl {
    #[allow(clippy::similar_names, reason = "TMDB and TVDB ids")]
    async fn fetch_by_ref(
        &self,
        provider_type: &str,
        provider_id: i64,
        media_type: &str,
        fetch_episodes: bool,
        season_order: Option<&str>,
    ) -> Result<ProviderMetadata, MetadataFetchError> {
        let provider = Provider::parse(provider_type).ok_or_else(|| {
            MetadataFetchError::Invalid(format!("unknown metadata provider {provider_type}"))
        })?;
        if provider_id <= 0 {
            return Err(MetadataFetchError::Invalid(format!(
                "invalid provider id {provider_id}"
            )));
        }
        let kind = MediaKind::parse(media_type).ok_or_else(|| {
            MetadataFetchError::Invalid(format!("unknown media type {media_type}"))
        })?;
        let opts = FetchOptions {
            media_type: Some(kind),
            append_to_response: Some(default_append_to_response(kind)),
            season_order: season_order.and_then(crate::options::SeasonOrder::parse),
            ..FetchOptions::default()
        };
        let reference = Ref {
            provider,
            id: provider_id,
        };
        let meta = self
            .metadata
            .fetch(reference, &opts)
            .await
            .map_err(map_error)?;
        let episodes = if fetch_episodes && kind == MediaKind::TvShow {
            self.season_episodes(reference, provider_type, provider_id, &meta)
                .await
        } else {
            Vec::new()
        };
        Ok(provider_metadata(
            &meta,
            provider,
            provider_id,
            kind,
            episodes,
        ))
    }

    async fn fetch_add_metadata(
        &self,
        provider_type: &str,
        provider_id: i64,
        media_type: &str,
        fetch_episodes: bool,
    ) -> Result<ProviderMetadata, MetadataFetchError> {
        let provider = Provider::parse(provider_type).ok_or_else(|| {
            MetadataFetchError::Invalid(format!("unknown metadata provider {provider_type}"))
        })?;
        if provider_id <= 0 {
            return Err(MetadataFetchError::Invalid(format!(
                "invalid provider id {provider_id}"
            )));
        }
        let kind = MediaKind::parse(media_type).ok_or_else(|| {
            MetadataFetchError::Invalid(format!("unknown media type {media_type}"))
        })?;
        let reference = Ref {
            provider,
            id: provider_id,
        };
        let opts = FetchOptions {
            media_type: Some(kind),
            ..FetchOptions::default()
        };
        let meta = self
            .metadata
            .fetch_by_ref(reference, &opts)
            .await
            .map_err(map_error)?;
        let episodes = if fetch_episodes && kind == MediaKind::TvShow {
            self.season_episodes(reference, provider_type, provider_id, &meta)
                .await
        } else {
            Vec::new()
        };
        Ok(provider_metadata(
            &meta,
            provider,
            provider_id,
            kind,
            episodes,
        ))
    }

    async fn search_add(
        &self,
        provider_type: &str,
        media_type: &str,
        query: &str,
        year: Option<i32>,
    ) -> Result<Vec<ProviderSearchResult>, MetadataFetchError> {
        let provider = Provider::parse(provider_type).ok_or_else(|| {
            MetadataFetchError::Invalid(format!("unknown metadata provider {provider_type}"))
        })?;
        let kind = MediaKind::parse(media_type).ok_or_else(|| {
            MetadataFetchError::Invalid(format!("unknown media type {media_type}"))
        })?;
        let opts = SearchOptions {
            media_type: Some(kind),
            year,
            provider: Some(provider),
            ..SearchOptions::default()
        };
        let results = self
            .metadata
            .search_uncached(query, &opts)
            .await
            .map_err(map_error)?;
        Ok(results.into_iter().map(search_hit).collect())
    }

    async fn collection_parts(
        &self,
        collection_id: i64,
    ) -> Result<Option<ProviderCollection>, MetadataFetchError> {
        let collection = self
            .metadata
            .fetch_collection(collection_id, None)
            .await
            .map_err(map_error)?;
        let part_tmdb_ids = collection
            .parts
            .iter()
            .filter_map(|part| part.provider_id.parse::<i32>().ok())
            .filter(|id| *id > 0)
            .collect();
        Ok(Some(ProviderCollection {
            name: collection.name,
            part_tmdb_ids,
        }))
    }

    async fn match_candidates(
        &self,
        library_path: &LibraryPathData,
        candidates: &[OutstandingCandidate],
    ) -> Result<HashMap<uuid::Uuid, CandidateMatchOutcome>, String> {
        let tv_provider = tv_provider_for_library(library_path);
        let results = self
            .batch
            .match_candidates(library_path, candidates, tv_provider)
            .await;
        let mut out = HashMap::with_capacity(candidates.len());
        for (candidate, result) in candidates.iter().zip(results) {
            out.insert(
                candidate.id,
                outcome_for_candidate(candidate.id, candidate.media_type.as_deref(), result),
            );
        }
        Ok(out)
    }

    async fn search(
        &self,
        provider_type: &str,
        media_type: &str,
        query: &str,
        year: Option<i32>,
        restrictions: &Restrictions,
    ) -> Result<Vec<ProviderSearchResult>, MetadataFetchError> {
        let provider = Provider::parse(provider_type).ok_or_else(|| {
            MetadataFetchError::Invalid(format!("unknown metadata provider {provider_type}"))
        })?;
        let kind = MediaKind::parse(media_type).ok_or_else(|| {
            MetadataFetchError::Invalid(format!("unknown media type {media_type}"))
        })?;
        let opts = |year: Option<i32>| SearchOptions {
            media_type: Some(kind),
            year,
            provider: Some(provider),
            ..SearchOptions::default()
        };
        let results = match year {
            Some(y) => {
                let with_year = self
                    .metadata
                    .search(query, &opts(Some(y)))
                    .await
                    .map_err(map_error)?;
                if with_year.is_empty() {
                    self.metadata
                        .search(query, &opts(None))
                        .await
                        .map_err(map_error)?
                } else {
                    with_year
                }
            }
            None => self
                .metadata
                .search(query, &opts(None))
                .await
                .map_err(map_error)?,
        };
        let visible = self.metadata.filter_results(results, restrictions).await;
        Ok(visible.into_iter().map(search_hit).collect())
    }

    async fn fetch_season(
        &self,
        provider_type: &str,
        provider_id: i64,
        season_number: i32,
        tvdb_season_id: Option<i64>,
        original_language: Option<&str>,
    ) -> Result<Vec<ProviderEpisode>, MetadataFetchError> {
        let provider = Provider::parse(provider_type).ok_or_else(|| {
            MetadataFetchError::Invalid(format!("unknown metadata provider {provider_type}"))
        })?;
        if provider_id <= 0 {
            return Err(MetadataFetchError::Invalid(format!(
                "invalid provider id {provider_id}"
            )));
        }
        let opts = SeasonOptions {
            language: None,
            tvdb_season_id,
            original_language: original_language.map(str::to_owned),
        };
        let reference = Ref {
            provider,
            id: provider_id,
        };
        let season = self
            .metadata
            .fetch_season(reference, i64::from(season_number), &opts)
            .await
            .map_err(map_error)?;
        Ok(season_episodes(&season, i64::from(season_number)))
    }
}

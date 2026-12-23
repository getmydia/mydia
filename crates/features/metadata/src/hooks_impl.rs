//! The library hooks this slice implements: [`CuratedLists`] for the player
//! GraphQL `trendingInLibrary`, [`Recommendations`] for its `similar`, and
//! [`MediaNfoWriter`] for `.nfo` sidecars
//! (`Mydia.Metadata.NfoWriter`).

use async_trait::async_trait;
use mydia_library::Library;
use mydia_library::hooks::{
    CuratedListKind, CuratedLists, CuratedPage, MediaNfoWriter, Recommendations,
};
use uuid::Uuid;

use crate::service::Metadata;
use crate::types::{CuratedList, MediaKind};

/// TMDB trending and popular through the relay (cached as [`Metadata::curated`]).
#[async_trait]
impl CuratedLists for Metadata {
    async fn page(
        &self,
        list: CuratedListKind,
        kind: &str,
        page: u32,
    ) -> Result<CuratedPage, String> {
        let kind = MediaKind::parse(kind).ok_or_else(|| format!("unknown media type {kind}"))?;
        let list = match list {
            CuratedListKind::Trending => CuratedList::Trending,
            CuratedListKind::Popular => CuratedList::Popular,
        };
        let fetched = self
            .curated(list, kind, page)
            .await
            .map_err(|e| e.to_string())?;
        Ok(CuratedPage {
            tmdb_ids: fetched
                .results
                .iter()
                .filter_map(|r| r.provider_id.parse().ok())
                .collect(),
            total_pages: Some(fetched.total_pages),
        })
    }
}

/// TMDB's recommendations, then its similar titles, from the same cached
/// answer (24 hours) as the web UI's "More like this". The whole pools, since
/// the library keeps only the titles it holds.
#[async_trait]
impl Recommendations for Metadata {
    async fn tmdb_ids(&self, tmdb_id: i64, kind: &str) -> Result<Vec<i64>, String> {
        let kind = MediaKind::parse(kind).ok_or_else(|| format!("unknown media type {kind}"))?;
        let _permit = if self.has_recommendations(tmdb_id, kind) {
            None
        } else {
            let permit = self.recommendation_lookups.try_acquire();
            Some(permit.map_err(|_| "too many recommendation lookups are running")?)
        };
        let pools = self
            .fetch_recommendations(tmdb_id, kind, None)
            .await
            .map_err(|e| e.to_string())?;
        Ok(pools
            .recommendations
            .iter()
            .chain(&pools.similar)
            .filter_map(|r| r.provider_id.parse().ok())
            .collect())
    }
}

/// `Mydia.Metadata.NfoWriter`: the XML generation and sidecar writing live in
/// [`crate::nfo`].
#[async_trait]
impl MediaNfoWriter for Metadata {
    async fn maybe_write_nfos(&self, library: &Library, media_item_id: Uuid) -> Result<(), String> {
        crate::nfo::maybe_write_nfos(library, media_item_id).await
    }
}

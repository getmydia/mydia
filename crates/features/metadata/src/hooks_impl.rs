//! The library hooks this slice implements: [`CuratedLists`] for the player
//! GraphQL `trendingInLibrary`, and [`MediaNfoWriter`] for `.nfo` sidecars
//! (`Mydia.Metadata.NfoWriter`).

use async_trait::async_trait;
use mydia_library::Library;
use mydia_library::hooks::{CuratedListKind, CuratedLists, CuratedPage, MediaNfoWriter};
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

/// `Mydia.Metadata.NfoWriter`: the XML generation and sidecar writing live in
/// [`crate::nfo`].
#[async_trait]
impl MediaNfoWriter for Metadata {
    async fn maybe_write_nfos(&self, library: &Library, media_item_id: Uuid) -> Result<(), String> {
        crate::nfo::maybe_write_nfos(library, media_item_id).await
    }
}

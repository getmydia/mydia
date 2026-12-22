//! `release_blacklist` hook implementation for the `indexers` slice's
//! automatic search jobs (`Mydia.Downloads.Blacklists.reject_blacklisted/2`).
//!
//! `indexers` sits below `downloads` in the slice order, so it defines the
//! [`ReleaseBlacklist`] trait and `downloads` registers this implementation in
//! `Services` from `DownloadsFeature::provide`.

use mydia_indexers::hooks::ReleaseBlacklist;
use mydia_indexers::model::SearchResult;

use crate::blacklist::{fallback_guid, info_hash_from_url};
use crate::error::DownloadsError;
use crate::service::Downloads;

/// `DownloadsFeature`'s `ReleaseBlacklist` implementation: checks each result's
/// `(indexer, guid)`/fallback keys and magnet info hash against active bans.
#[derive(Clone)]
pub struct DownloadsReleaseBlacklist {
    downloads: Downloads,
}

impl DownloadsReleaseBlacklist {
    pub fn new(downloads: Downloads) -> Self {
        Self { downloads }
    }

    async fn is_banned(&self, result: &SearchResult) -> Result<bool, DownloadsError> {
        if result.indexer.trim().is_empty() {
            return Ok(false);
        }
        // `Blacklists.release_guids/1`: the result's own guid (else the
        // `sha256:` fallback) plus the legacy fallback key.
        let primary = result
            .guid
            .as_deref()
            .filter(|guid| !guid.is_empty())
            .map_or_else(
                || {
                    fallback_guid(
                        Some(&result.indexer),
                        Some(&result.title),
                        Some(result.size),
                    )
                },
                str::to_owned,
            );
        let legacy = fallback_guid(
            Some(&result.indexer),
            Some(&result.title),
            Some(result.size),
        );
        let mut keys = vec![primary];
        if legacy != keys[0] {
            keys.push(legacy);
        }
        for guid in &keys {
            if self.downloads.is_blacklisted(&result.indexer, guid).await? {
                return Ok(true);
            }
        }
        if let Some(hash) = info_hash_from_url(Some(&result.download_url))
            && self
                .downloads
                .active_blacklist_by_info_hash(&hash)
                .await?
                .is_some()
        {
            return Ok(true);
        }
        Ok(false)
    }
}

#[async_trait::async_trait]
impl ReleaseBlacklist for DownloadsReleaseBlacklist {
    async fn reject(&self, results: Vec<SearchResult>) -> Result<Vec<SearchResult>, String> {
        let mut kept = Vec::with_capacity(results.len());
        for result in results {
            match self.is_banned(&result).await {
                Ok(true) => {
                    tracing::info!(
                        indexer = %result.indexer,
                        title = %result.title,
                        "Rejected blacklisted release"
                    );
                }
                Ok(false) => kept.push(result),
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(kept)
    }
}

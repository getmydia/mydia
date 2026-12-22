//! `Mydia.Downloads.UntrackedMatcher`: detects and adopts torrents found in a
//! download client that Mydia did not add, matching them against the library
//! at the higher adoption confidence bar.

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;

use mydia_core::error_report::{ErrorReport, ErrorReporter, StackFrame, catch_panic};
use mydia_library::Library;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::clients::adapter_for;
use crate::entities::downloads;
use crate::external_policy::{self, EffectiveMode};
use crate::history::NewDownload;
use crate::model::{ClientConfig, ClientType, DownloadStatus, ListOptions};
use crate::release_intake::parse_release;
use crate::service::Downloads;
use crate::torrent_matcher::{CandidatePool, MatchOptions, find_match_in};

/// Adoption physically relocates a file the operator owns, so it is held to a
/// higher bar than the matcher's own default threshold
/// (`UntrackedMatcher.@adoption_confidence`).
pub const ADOPTION_CONFIDENCE: f64 = 0.9;

const MAX_CLIENT_CONCURRENCY: usize = 10;

/// A torrent discovered in a client that Mydia does not track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UntrackedTorrent {
    pub client_name: String,
    pub id: String,
    pub name: String,
    pub size: i64,
}

impl UntrackedTorrent {
    fn from_status(client_name: &str, status: &DownloadStatus) -> Self {
        Self {
            client_name: client_name.to_owned(),
            id: status.id.clone(),
            name: status.name.clone(),
            size: status.size,
        }
    }
}

/// Why an untracked torrent was not adopted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MatchFailure {
    #[error("no_library_match")]
    NoLibraryMatch,
    #[error("create_download_failed: {0}")]
    CreateFailed(String),
    #[error("match_exception")]
    MatchException,
}

/// Applies the client's external-torrent policy and attaches the client name
/// to the survivors (`UntrackedMatcher.adoptable_torrents/2`).
#[must_use]
pub fn adoptable_torrents(
    config: &ClientConfig,
    torrents: &[DownloadStatus],
) -> Vec<UntrackedTorrent> {
    torrents
        .iter()
        .filter(|status| external_policy::adopt(config, status))
        .map(|status| UntrackedTorrent::from_status(&config.name, status))
        .collect()
}

/// Finds untracked torrents in download clients and attempts to match them
/// with library items, adopting those above the adoption confidence
/// (`UntrackedMatcher.find_and_match_untracked/0`).
pub async fn find_and_match_untracked(
    downloads: &Downloads,
    reporter: Option<&Arc<dyn ErrorReporter>>,
) -> Vec<downloads::Model> {
    tracing::info!("Searching for untracked torrents in download clients");
    let client_torrents = fetch_all_client_torrents(downloads).await;
    let tracked = downloads.list_downloads().await.unwrap_or_default();
    let tracked_ids: HashSet<(Option<String>, Option<String>)> = tracked
        .into_iter()
        .map(|download| (download.download_client, download.download_client_id))
        .collect();
    let untracked: Vec<UntrackedTorrent> = client_torrents
        .into_iter()
        .filter(|torrent| {
            !tracked_ids.contains(&(Some(torrent.client_name.clone()), Some(torrent.id.clone())))
        })
        .collect();
    tracing::info!(count = untracked.len(), "Found untracked torrent(s)");

    let library = Library::new(
        downloads.db.clone(),
        downloads.clock.clone(),
        downloads.events.clone(),
    );
    let untracked_count = untracked.len();
    let mut not_imported = Vec::new();
    for torrent in untracked {
        match library
            .torrent_already_imported(&torrent.client_name, &torrent.id)
            .await
        {
            Ok(true) => {
                tracing::debug!(
                    client = %torrent.client_name,
                    client_id = %torrent.id,
                    name = %torrent.name,
                    "Skipping already-imported torrent"
                );
            }
            Ok(false) => not_imported.push(torrent),
            Err(error) => {
                tracing::warn!(
                    client = %torrent.client_name,
                    client_id = %torrent.id,
                    %error,
                    "Could not check whether torrent was already imported"
                );
                not_imported.push(torrent);
            }
        }
    }
    tracing::info!(
        count = not_imported.len(),
        already_in_library = untracked_count.saturating_sub(not_imported.len()),
        "Untracked torrents not yet imported"
    );
    if not_imported.is_empty() {
        return Vec::new();
    }
    let pool = match CandidatePool::load(&library, false).await {
        Ok(pool) => pool,
        Err(error) => {
            tracing::error!(
                %error,
                "Could not load library items for untracked torrent matching"
            );
            return Vec::new();
        }
    };
    let mut matched = Vec::new();
    for torrent in &not_imported {
        if let Ok(download) =
            safe_process_untracked_torrent(downloads, &pool, reporter, torrent).await
        {
            matched.push(download);
        }
    }
    matched
}

async fn fetch_all_client_torrents(downloads: &Downloads) -> Vec<UntrackedTorrent> {
    let configs = downloads.list_client_configs().await.unwrap_or_default();
    let enabled: Vec<&ClientConfig> = configs.iter().filter(|config| config.enabled).collect();
    if enabled.is_empty() {
        tracing::warn!("No download clients configured");
        return Vec::new();
    }
    let torrent_clients: Vec<ClientConfig> = enabled
        .into_iter()
        .filter(|config| {
            matches!(
                config.client_type,
                ClientType::Qbittorrent | ClientType::Transmission | ClientType::Rqbit
            )
        })
        .filter(|config| external_policy::effective_mode(config) != EffectiveMode::Ignore)
        .cloned()
        .collect();
    let permits = Arc::new(Semaphore::new(MAX_CLIENT_CONCURRENCY));
    let mut tasks = JoinSet::new();
    for config in torrent_clients {
        let permits = Arc::clone(&permits);
        tasks.spawn(async move {
            let Ok(_permit) = permits.acquire_owned().await else {
                return Vec::new();
            };
            fetch_client_torrents(&config).await
        });
    }
    let mut torrents = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok(mut client_torrents) => torrents.append(&mut client_torrents),
            Err(error) => tracing::warn!(%error, "Untracked torrent client fetch task failed"),
        }
    }
    torrents
}

async fn fetch_client_torrents(config: &ClientConfig) -> Vec<UntrackedTorrent> {
    let adapter = adapter_for(config.client_type);
    let adapter_config = config.adapter_config();
    match adapter
        .list_torrents(&adapter_config, &ListOptions::default())
        .await
    {
        Ok(torrents) => adoptable_torrents(config, &torrents),
        Err(error) => {
            tracing::warn!(
                client = %config.name,
                %error,
                "Failed to list downloads from client"
            );
            Vec::new()
        }
    }
}

/// Runs one torrent's processing so that a panic fails only that torrent and
/// is reported to the error tracker
/// (`UntrackedMatcher.safe_process_untracked_torrent/1`).
pub async fn safe_process_untracked_torrent(
    downloads: &Downloads,
    pool: &CandidatePool,
    reporter: Option<&Arc<dyn ErrorReporter>>,
    torrent: &UntrackedTorrent,
) -> Result<downloads::Model, MatchFailure> {
    isolated_process(
        reporter,
        torrent,
        process_untracked_torrent(downloads, pool, torrent),
    )
    .await
}

async fn isolated_process<F>(
    reporter: Option<&Arc<dyn ErrorReporter>>,
    torrent: &UntrackedTorrent,
    process: F,
) -> Result<downloads::Model, MatchFailure>
where
    F: Future<Output = Result<downloads::Model, MatchFailure>>,
{
    match catch_panic(process).await {
        Ok(result) => result,
        Err(message) => {
            tracing::error!(
                torrent_name = %torrent.name,
                client = %torrent.client_name,
                error = %message,
                "Exception matching untracked torrent, continuing pass"
            );
            if let Some(reporter) = reporter {
                reporter.report(
                    ErrorReport::panic(message)
                        .frame(StackFrame::new(
                            "Mydia.Downloads.UntrackedMatcher",
                            "safe_process_untracked_torrent",
                            1,
                        ))
                        .context("torrent_name", torrent.name.clone())
                        .context("client", torrent.client_name.clone()),
                );
            }
            Err(MatchFailure::MatchException)
        }
    }
}

/// Parses, matches and records one untracked torrent
/// (`UntrackedMatcher.process_untracked_torrent/1`). Nothing is written when
/// the release does not parse or match the library above the adoption bar.
pub async fn process_untracked_torrent(
    downloads: &Downloads,
    pool: &CandidatePool,
    torrent: &UntrackedTorrent,
) -> Result<downloads::Model, MatchFailure> {
    tracing::debug!(name = %torrent.name, "Processing untracked torrent");
    let Ok(parsed_info) = parse_release(&torrent.name) else {
        tracing::debug!(
            name = %torrent.name,
            "No library match for torrent (unparseable release name)"
        );
        return Err(MatchFailure::NoLibraryMatch);
    };
    let options = MatchOptions {
        confidence_threshold: ADOPTION_CONFIDENCE,
        monitored_only: false,
        require_id_match: false,
    };
    let matched = match find_match_in(pool, &parsed_info, &options) {
        Ok(matched) => matched,
        Err(reason) => {
            tracing::debug!(name = %torrent.name, ?reason, "No library match for torrent");
            return Err(MatchFailure::NoLibraryMatch);
        }
    };
    match create_download_record(downloads, torrent, &matched, &parsed_info).await {
        Ok(download) => {
            tracing::info!(
                torrent_id = %torrent.id,
                client = %torrent.client_name,
                media_item_id = %matched.media_item.id,
                confidence = matched.confidence,
                "Successfully matched and tracked torrent"
            );
            downloads
                .record_download_adopted(&download, matched.confidence)
                .await;
            Ok(download)
        }
        Err(error) => {
            tracing::warn!(
                torrent_name = %torrent.name,
                %error,
                "Failed to create download record"
            );
            Err(MatchFailure::CreateFailed(error.to_string()))
        }
    }
}

async fn create_download_record(
    downloads: &Downloads,
    torrent: &UntrackedTorrent,
    matched: &crate::torrent_matcher::TorrentMatch,
    parsed_info: &mydia_release_parser::ParsedFileInfo,
) -> Result<downloads::Model, crate::DownloadsError> {
    let metadata = json!({
        "size": torrent.size,
        "seeders": Value::Null,
        "leechers": Value::Null,
        "quality": parsed_info.quality.resolution,
        "source": parsed_info.quality.source,
        "codec": parsed_info.quality.codec,
        "matched_from_client": true,
        "match_confidence": matched.confidence,
        "match_reason": matched.match_reason,
    });
    let new = NewDownload {
        media_item_id: Some(matched.media_item.id),
        episode_id: matched.episode.as_ref().map(|episode| episode.id),
        library_path_id: None,
        indexer: Some("manual".to_owned()),
        title: torrent.name.clone(),
        download_url: None,
        download_client: Some(torrent.client_name.clone()),
        download_client_id: Some(torrent.id.clone()),
        metadata: Some(metadata),
    };
    downloads.create_download(new).await
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::panic,
        clippy::unwrap_used,
        reason = "test: a panic is the failure being isolated"
    )]

    use std::sync::Mutex;

    use mydia_core::error_report::{ErrorReport, PANIC_KIND};

    use super::*;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<ErrorReport>>);

    impl ErrorReporter for Recorder {
        fn report(&self, report: ErrorReport) {
            self.0.lock().unwrap().push(report);
        }
    }

    #[tokio::test]
    async fn a_panicking_torrent_is_contained_and_reported() {
        let recorder = Arc::new(Recorder::default());
        let reporter: Arc<dyn ErrorReporter> = recorder.clone();
        let torrent = UntrackedTorrent {
            client_name: "qbit".to_owned(),
            id: "hash-1".to_owned(),
            name: "The.Matrix.1999.1080p.BluRay.x264-GROUP".to_owned(),
            size: 1_000_000,
        };
        let result: Result<downloads::Model, MatchFailure> =
            isolated_process(Some(&reporter), &torrent, async {
                panic!("boom in processing")
            })
            .await;
        assert_eq!(result.unwrap_err(), MatchFailure::MatchException);
        let reports = recorder.0.lock().unwrap();
        assert_eq!(reports.len(), 1);
        let report = &reports[0];
        assert_eq!(report.kind, PANIC_KIND);
        assert!(report.reason.contains("boom in processing"));
        assert_eq!(report.context["torrent_name"], json!(torrent.name));
        assert_eq!(report.context["client"], json!("qbit"));
        assert_eq!(
            report.stacktrace[0].module,
            "Mydia.Downloads.UntrackedMatcher"
        );
    }
}

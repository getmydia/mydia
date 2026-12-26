//! `Mydia.Downloads.ExternalTorrents` and its `Classifier`: torrents that
//! live in a download client but do not belong to Mydia.
//!
//! Derived on every scan and never written to the database. A torrent
//! qualifies when it is in a configured torrent client and Mydia has neither a
//! download row for it (`downloads`) nor imported files carrying its
//! provenance (`media_files.metadata`). Results are cached in memory and read
//! without I/O; `refresh` scans every client and stores the result.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::hash::BuildHasher;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use mydia_core::error_report::{ErrorReport, ErrorReporter, StackFrame, panic_message};
use mydia_library::Library;
use mydia_library::imports::MEDIA_IMPORT;
use mydia_release_parser::{MediaType, ParsedFileInfo};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::clients::adapter_for;
use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::events::ExternalScanUpdated;
use crate::external_policy::{self, Decision};
use crate::history::NewDownload;
use crate::import_jobs::whole_import_args;
use crate::model::{ClientConfig, ClientType, DownloadState, DownloadStatus, ListOptions};
use crate::release_intake::parse_release;
use crate::service::Downloads;
use crate::torrent_matcher::{CandidatePool, CandidateSuggestion, find_top_candidates_in};

/// How many clients a scan lists at once (`ExternalTorrents`'s
/// `Task.async_stream` `max_concurrency`).
const MAX_CLIENT_CONCURRENCY: usize = 10;

/// Suggestions carried per torrent (`Classifier.@max_suggestions`).
const MAX_SUGGESTIONS: usize = 3;

/// Where an external torrent renders (`ExternalTorrent.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalTorrentKind {
    /// A parseable movie or TV release from a client whose policy would adopt
    /// it (the Issues tab).
    NeedsMatching,
    /// Anything else (the External tab).
    External,
}

/// A torrent sitting in a download client that Mydia does not manage.
#[derive(Debug, Clone, PartialEq)]
pub struct ExternalTorrent {
    pub id: String,
    pub client_name: String,
    pub client_id: String,
    pub title: String,
    pub kind: ExternalTorrentKind,
    pub status: DownloadState,
    pub progress: f64,
    pub size: i64,
    pub download_speed: i64,
    pub eta: Option<i64>,
    pub ratio: f64,
    pub save_path: String,
    pub parsed: Option<ParsedFileInfo>,
    /// The client's `external_torrents` policy refused to adopt this torrent.
    pub excluded_by_policy: bool,
    pub suggestions: Vec<CandidateSuggestion>,
}

/// The result of one pass over the download clients (`ExternalScan`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExternalScan {
    pub needs_matching: Vec<ExternalTorrent>,
    pub external: Vec<ExternalTorrent>,
    pub scanned_at: Option<DateTime<Utc>>,
    /// The clients whose listing call errored, by name.
    pub failed_clients: Vec<String>,
}

impl ExternalScan {
    /// The scan shown before the first refresh has landed (`scanned_at` nil
    /// means "not scanned yet", not "scanned and found nothing").
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }
}

/// Stable across scans so view patches update rows in place: the first 16 hex
/// digits of `sha256(client_name \0 client_id)` (`Classifier.stable_id/2`).
#[must_use]
pub fn stable_id(client_name: &str, client_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(client_name.as_bytes());
    hasher.update([0]);
    hasher.update(client_id.as_bytes());
    let digest = hasher.finalize();
    let mut id = String::with_capacity(16);
    for byte in &digest[..8] {
        let _ = write!(id, "{byte:02x}");
    }
    id
}

/// Drops every listed torrent Mydia already tracks or has already imported
/// (`ExternalTorrents.subtract_known/1`).
#[must_use]
pub fn subtract_known<S: BuildHasher>(
    listings: Vec<(String, Vec<DownloadStatus>)>,
    tracked: &HashSet<(String, String), S>,
    imported: &HashSet<(String, String), S>,
) -> Vec<(String, DownloadStatus)> {
    listings
        .into_iter()
        .flat_map(|(client_name, statuses)| {
            statuses
                .into_iter()
                .map(move |status| (client_name.clone(), status))
        })
        .filter(|(client_name, status)| {
            let pair = (client_name.clone(), status.id.clone());
            !tracked.contains(&pair) && !imported.contains(&pair)
        })
        .collect()
}

/// Attaches each entry's adoption decision from its client's config
/// (`ExternalTorrents.decide_all/2`). A client that disappeared between fetch
/// and classify keeps the `adopt` decision.
#[must_use]
pub fn decide_all<S: BuildHasher>(
    entries: Vec<(String, DownloadStatus)>,
    configs_by_name: &HashMap<String, ClientConfig, S>,
) -> Vec<(String, DownloadStatus, Decision)> {
    entries
        .into_iter()
        .map(|(client_name, status)| {
            let decision = configs_by_name
                .get(&client_name)
                .map_or(Decision::Adopt, |config| {
                    external_policy::decide(config, &status)
                });
            (client_name, status, decision)
        })
        .collect()
}

/// Splits foreign client torrents into those Mydia could match and "not
/// Mydia's" (`Classifier.classify/2`). Only entries the client's policy would
/// adopt can reach `needs_matching`.
#[must_use]
pub fn classify(
    entries: &[(String, DownloadStatus, Decision)],
    pool: &CandidatePool,
    reporter: Option<&Arc<dyn ErrorReporter>>,
) -> (Vec<ExternalTorrent>, Vec<ExternalTorrent>) {
    let mut needs_matching = Vec::new();
    let mut external = Vec::new();
    for (client_name, status, decision) in entries {
        let torrent = build(client_name, status, *decision, pool, reporter);
        if torrent.kind == ExternalTorrentKind::NeedsMatching {
            needs_matching.push(torrent);
        } else {
            external.push(torrent);
        }
    }
    (needs_matching, external)
}

fn build(
    client_name: &str,
    status: &DownloadStatus,
    decision: Decision,
    pool: &CandidatePool,
    reporter: Option<&Arc<dyn ErrorReporter>>,
) -> ExternalTorrent {
    let mut torrent = ExternalTorrent {
        id: stable_id(client_name, &status.id),
        client_name: client_name.to_owned(),
        client_id: status.id.clone(),
        title: status.name.clone(),
        kind: ExternalTorrentKind::External,
        status: status.state,
        progress: status.progress,
        size: status.size,
        download_speed: status.download_speed,
        eta: status.eta,
        ratio: status.ratio,
        save_path: status.save_path.clone(),
        parsed: None,
        excluded_by_policy: decision != Decision::Adopt,
        suggestions: Vec::new(),
    };
    match parse_release(&status.name) {
        Ok(parsed) if matches!(parsed.r#type, MediaType::Movie | MediaType::TvShow) => {
            torrent.suggestions = suggestions_for(decision, &parsed, pool, reporter);
            torrent.kind = kind_for(decision);
            torrent.parsed = Some(parsed);
        }
        Ok(parsed) => torrent.parsed = Some(parsed),
        Err(_) => {}
    }
    torrent
}

fn kind_for(decision: Decision) -> ExternalTorrentKind {
    if decision == Decision::Adopt {
        ExternalTorrentKind::NeedsMatching
    } else {
        ExternalTorrentKind::External
    }
}

/// A category-scoped exclusion still gets suggestions (a manual pull is
/// plausible); an ignored client is not scored at all.
fn suggestions_for(
    decision: Decision,
    parsed: &ParsedFileInfo,
    pool: &CandidatePool,
    reporter: Option<&Arc<dyn ErrorReporter>>,
) -> Vec<CandidateSuggestion> {
    if decision == Decision::ExcludedByIgnore {
        return Vec::new();
    }
    match std::panic::catch_unwind(AssertUnwindSafe(|| {
        find_top_candidates_in(pool, parsed, MAX_SUGGESTIONS)
    })) {
        Ok(suggestions) => suggestions,
        Err(payload) => {
            let message = panic_message(&*payload);
            tracing::warn!(
                error = %message,
                parsed_title = ?parsed.title,
                "Failed to find match candidates"
            );
            if let Some(reporter) = reporter {
                reporter.report(
                    ErrorReport::panic(message)
                        .frame(StackFrame::new(
                            "Mydia.Downloads.ExternalTorrents.Classifier",
                            "suggestions",
                            2,
                        ))
                        .context(
                            "parsed_title",
                            parsed
                                .title
                                .clone()
                                .map_or(serde_json::Value::Null, serde_json::Value::String),
                        ),
                );
            }
            Vec::new()
        }
    }
}

impl Downloads {
    /// `ExternalTorrents.get/0`: reads the cached scan and never performs I/O.
    #[must_use]
    pub fn external_scan(&self) -> ExternalScan {
        self.external_scan
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// `ExternalTorrents.put/1`: stores a scan in the cache and tells the open
    /// pages.
    pub fn put_external_scan(&self, scan: ExternalScan) {
        *self
            .external_scan
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = scan;
        self.events.publish(ExternalScanUpdated {});
    }

    /// Drops one torrent from the cached scan, so it leaves the page without
    /// waiting for the next scan.
    fn forget_external_torrent(&self, id: &str) {
        {
            let mut scan = self
                .external_scan
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            scan.needs_matching.retain(|torrent| torrent.id != id);
            scan.external.retain(|torrent| torrent.id != id);
        }
        self.events.publish(ExternalScanUpdated {});
    }

    /// `Queue.adopt_external_torrent/3`: records a download for a torrent
    /// Mydia did not start and queues its import. The row looks like one
    /// Mydia grabbed, so everything downstream treats it as ordinary work.
    /// A torrent that already has a row is `Conflict("already_tracked")`.
    pub async fn adopt_external_torrent(
        &self,
        torrent: &ExternalTorrent,
        media_item_id: Uuid,
        episode_id: Option<Uuid>,
    ) -> Result<downloads::Model, DownloadsError> {
        let created = self
            .create_download(NewDownload {
                media_item_id: Some(media_item_id),
                episode_id,
                indexer: Some("manual".to_owned()),
                title: torrent.title.clone(),
                download_client: Some(torrent.client_name.clone()),
                download_client_id: Some(torrent.client_id.clone()),
                metadata: Some(json!({
                    "size": torrent.size,
                    "save_path": torrent.save_path,
                    "matched_from_client": true,
                })),
                ..NewDownload::default()
            })
            .await;
        if let Ok(_) | Err(DownloadsError::Conflict(_)) = &created {
            self.forget_external_torrent(&torrent.id);
        }
        let download = created?;
        let args = whole_import_args(download.id.0, Some(&torrent.save_path));
        self.replace_download_job(download, &MEDIA_IMPORT, args, |_| {})
            .await
    }

    /// `Queue.remove_external_torrent/2`: removes a torrent without a download
    /// row from its client. One the client no longer has counts as removed.
    pub async fn remove_external_torrent(
        &self,
        torrent: &ExternalTorrent,
        delete_files: bool,
    ) -> Result<(), DownloadsError> {
        self.remove_client_torrent(&torrent.client_name, &torrent.client_id, delete_files)
            .await
            .map_err(|error| DownloadsError::unavailable(error.to_string()))?;
        self.forget_external_torrent(&torrent.id);
        Ok(())
    }

    /// `ExternalTorrents.find/1`: one torrent by its derived id across both
    /// lists of the cached scan.
    #[must_use]
    pub fn find_external_torrent(&self, id: &str) -> Option<ExternalTorrent> {
        let scan = self.external_scan();
        scan.needs_matching
            .into_iter()
            .chain(scan.external)
            .find(|torrent| torrent.id == id)
    }

    /// `ExternalTorrents.scan/0`: performs the scan without touching the
    /// cache.
    pub async fn scan_external_torrents(
        &self,
        reporter: Option<&Arc<dyn ErrorReporter>>,
    ) -> ExternalScan {
        let configs = match self.list_client_configs().await {
            Ok(configs) => configs,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "Could not load download client configs for external-torrent scan"
                );
                return ExternalScan::empty();
            }
        };
        // Every enabled torrent client is listed, including one set to
        // `ignore`: the External tab is where its torrents stay visible.
        let torrent_clients: Vec<ClientConfig> = configs
            .into_iter()
            .filter(|config| {
                config.enabled
                    && matches!(
                        config.client_type,
                        ClientType::Qbittorrent | ClientType::Transmission | ClientType::Rqbit
                    )
            })
            .collect();
        let configs_by_name: HashMap<String, ClientConfig> = torrent_clients
            .iter()
            .map(|config| (config.name.clone(), config.clone()))
            .collect();
        let (listings, failed_clients) = fetch_all(&torrent_clients).await;
        let tracked = tracked_client_pairs(self).await;
        let mut entries = subtract_known(listings, &tracked, &HashSet::new());
        let library = Library::new(self.db.clone(), self.clock.clone(), self.events.clone());
        let pairs: Vec<(String, String)> = entries
            .iter()
            .map(|(client_name, status)| (client_name.clone(), status.id.clone()))
            .collect();
        let imported = match library.imported_torrent_pairs(&pairs).await {
            Ok(imported) => imported,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "Could not check imported torrents for external-torrent scan"
                );
                HashSet::new()
            }
        };
        entries.retain(|(client_name, status)| {
            !imported.contains(&(client_name.clone(), status.id.clone()))
        });
        let decided = decide_all(entries, &configs_by_name);
        let (needs_matching, external) = if decided.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            let pool = match CandidatePool::load(&library, false).await {
                Ok(pool) => pool,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        "Could not load library items for external-torrent scan"
                    );
                    CandidatePool::default()
                }
            };
            classify(&decided, &pool, reporter)
        };
        ExternalScan {
            needs_matching,
            external,
            scanned_at: Some(self.now()),
            failed_clients,
        }
    }

    /// `ExternalTorrents.refresh/0`: scans every torrent client and stores the
    /// result in the cache.
    pub async fn refresh_external_torrents(
        &self,
        reporter: Option<&Arc<dyn ErrorReporter>>,
    ) -> ExternalScan {
        let scan = self.scan_external_torrents(reporter).await;
        self.put_external_scan(scan.clone());
        scan
    }
}

/// The `{download_client, download_client_id}` pairs of every tracked
/// download (`History.tracked_client_pairs/0`).
async fn tracked_client_pairs(downloads: &Downloads) -> HashSet<(String, String)> {
    downloads
        .list_downloads()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|row| Some((row.download_client?, row.download_client_id?)))
        .collect()
}

async fn fetch_all(clients: &[ClientConfig]) -> (Vec<(String, Vec<DownloadStatus>)>, Vec<String>) {
    let permits = Arc::new(Semaphore::new(MAX_CLIENT_CONCURRENCY));
    let mut handles = Vec::with_capacity(clients.len());
    for config in clients {
        let name = config.name.clone();
        let config = config.clone();
        let permits = Arc::clone(&permits);
        let handle = tokio::spawn(async move {
            let Ok(_permit) = permits.acquire_owned().await else {
                return Err(());
            };
            fetch_client_torrents(&config).await
        });
        handles.push((name, handle));
    }
    let mut listings = Vec::new();
    let mut failed = Vec::new();
    for (name, handle) in handles {
        match handle.await {
            Ok(Ok(statuses)) => listings.push((name, statuses)),
            Ok(Err(())) => failed.push(name),
            Err(error) => {
                tracing::warn!(client = %name, %error, "Listing torrents from client crashed");
                failed.push(name);
            }
        }
    }
    (listings, failed)
}

async fn fetch_client_torrents(config: &ClientConfig) -> Result<Vec<DownloadStatus>, ()> {
    let adapter = adapter_for(config.client_type);
    let adapter_config = config.adapter_config();
    match adapter
        .list_torrents(&adapter_config, &ListOptions::default())
        .await
    {
        Ok(statuses) => Ok(statuses),
        Err(error) => {
            config.log_failed_listing(&error);
            Err(())
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::float_cmp,
        clippy::unwrap_used,
        reason = "test: exact fixture values and failures must fail the test"
    )]

    use mydia_library::match_candidates::MatchCandidate;
    use serde_json::json;
    use uuid::Uuid;

    use super::*;

    fn client(
        name: &str,
        external_torrents: &str,
        category: Option<&str>,
        categories: serde_json::Value,
    ) -> ClientConfig {
        ClientConfig {
            id: name.to_owned(),
            name: name.to_owned(),
            client_type: ClientType::Qbittorrent,
            enabled: true,
            priority: 1,
            host: None,
            port: None,
            use_ssl: false,
            url_base: None,
            web_ui_url: None,
            username: None,
            password: None,
            api_key: None,
            category: category.map(str::to_owned),
            categories,
            priority_profile: json!({}),
            incomplete_grace_minutes: 60,
            download_directory: None,
            connection_settings: json!({}),
            remove_completed: false,
            external_torrents: external_torrents.to_owned(),
            updated_by_id: None,
            inserted_at: None,
            updated_at: None,
            runtime: false,
            built_in: None,
        }
    }

    fn status(id: &str, name: &str) -> DownloadStatus {
        let mut status = DownloadStatus::new(id, name, DownloadState::Downloading);
        status.progress = 42.0;
        status.size = 1_000_000;
        status.save_path = "/downloads".to_owned();
        status
    }

    fn entry(name: &str, decision: Decision) -> (String, DownloadStatus, Decision) {
        ("qbit".to_owned(), status("hash-1", name), decision)
    }

    fn movie(id: Uuid, title: &str, year: Option<i32>) -> MatchCandidate {
        MatchCandidate {
            id,
            kind: "movie".to_owned(),
            title: title.to_owned(),
            original_title: None,
            alternative_titles: Vec::new(),
            year,
            tmdb_id: None,
            tvdb_id: None,
            imdb_id: None,
            episodes: Vec::new(),
        }
    }

    fn show(id: Uuid, title: &str) -> MatchCandidate {
        MatchCandidate {
            id,
            kind: "tv_show".to_owned(),
            title: title.to_owned(),
            original_title: None,
            alternative_titles: Vec::new(),
            year: None,
            tmdb_id: None,
            tvdb_id: None,
            imdb_id: None,
            episodes: Vec::new(),
        }
    }

    fn empty_pool() -> CandidatePool {
        CandidatePool::default()
    }

    #[test]
    fn subtract_known_drops_tracked_and_imported_pairs() {
        let listings = vec![
            (
                "qbit".to_owned(),
                vec![
                    status("tracked", "Tracked.Release.2024"),
                    status("imported", "Imported.Release.2024"),
                    status("unknown", "ubuntu-24.04.iso"),
                ],
            ),
            (
                "transmission".to_owned(),
                vec![status("hash-a", "Release.2024")],
            ),
        ];
        let tracked: HashSet<(String, String)> = [("qbit".to_owned(), "tracked".to_owned())].into();
        let imported: HashSet<(String, String)> =
            [("qbit".to_owned(), "imported".to_owned())].into();
        let entries = subtract_known(listings, &tracked, &imported);
        let pairs: Vec<(String, String)> = entries
            .iter()
            .map(|(client, status)| (client.clone(), status.id.clone()))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("qbit".to_owned(), "unknown".to_owned()),
                ("transmission".to_owned(), "hash-a".to_owned()),
            ]
        );
    }

    #[test]
    fn decide_all_uses_the_client_config_and_defaults_to_adopt() {
        let configs: HashMap<String, ClientConfig> = [(
            "qbit".to_owned(),
            client("qbit", "ignore", Some("mydia"), json!({})),
        )]
        .into();
        let entries = vec![
            ("qbit".to_owned(), status("h1", "Movie.2024.1080p")),
            ("gone".to_owned(), status("h2", "Movie.2024.1080p")),
        ];
        let decided = decide_all(entries, &configs);
        assert_eq!(decided[0].2, Decision::ExcludedByIgnore);
        assert_eq!(decided[1].2, Decision::Adopt);
    }

    #[test]
    fn classify_splits_by_parsed_type_and_policy() {
        let (needs, external) = classify(
            &[entry(
                "Dune.Part.Two.2024.2160p.WEB-DL.x265-GROUP",
                Decision::Adopt,
            )],
            &empty_pool(),
            None,
        );
        assert_eq!(needs.len(), 1);
        assert!(external.is_empty());
        assert_eq!(needs[0].kind, ExternalTorrentKind::NeedsMatching);
        assert_eq!(needs[0].parsed.as_ref().unwrap().r#type, MediaType::Movie);
        assert!(!needs[0].excluded_by_policy);

        let (needs, external) = classify(
            &[entry(
                "The.Bear.S03E02.1080p.WEB-DL.x264-GROUP",
                Decision::Adopt,
            )],
            &empty_pool(),
            None,
        );
        assert_eq!(needs.len(), 1);
        assert!(external.is_empty());
        assert_eq!(needs[0].parsed.as_ref().unwrap().r#type, MediaType::TvShow);
    }

    #[test]
    fn classify_sends_non_media_and_rejected_names_to_external() {
        let (needs, external) = classify(
            &[entry("ubuntu-24.04-desktop-amd64.iso", Decision::Adopt)],
            &empty_pool(),
            None,
        );
        assert!(needs.is_empty());
        assert_eq!(external.len(), 1);
        assert_eq!(external[0].kind, ExternalTorrentKind::External);
        assert!(external[0].suggestions.is_empty());

        let (needs, external) = classify(
            &[entry(
                "From.S04E05.1080p.WEB.h264-ETHEL.exe",
                Decision::Adopt,
            )],
            &empty_pool(),
            None,
        );
        assert!(needs.is_empty());
        assert_eq!(external.len(), 1);
        assert!(external[0].parsed.is_none());
        assert!(external[0].suggestions.is_empty());
    }

    #[test]
    fn classify_policy_exclusions_are_external_and_flagged() {
        for decision in [Decision::ExcludedByIgnore, Decision::ExcludedByCategory] {
            let (needs, external) = classify(
                &[entry(
                    "Dune.Part.Two.2024.2160p.WEB-DL.x265-GROUP",
                    decision,
                )],
                &empty_pool(),
                None,
            );
            assert!(needs.is_empty());
            assert_eq!(external.len(), 1);
            assert_eq!(external[0].kind, ExternalTorrentKind::External);
            assert!(external[0].excluded_by_policy);
            assert!(external[0].parsed.is_some());
            assert!(external[0].suggestions.is_empty());
        }

        // A non-media name from an ignored client is still flagged.
        let (_, external) = classify(
            &[entry("ubuntu-24.04.iso", Decision::ExcludedByIgnore)],
            &empty_pool(),
            None,
        );
        assert!(external[0].excluded_by_policy);
    }

    #[test]
    fn classify_scores_suggestions_except_for_ignored_clients() {
        let bear = show(Uuid::new_v4(), "The Bear");
        let pool = CandidatePool {
            movies: Vec::new(),
            tv_shows: vec![bear.clone()],
        };
        let (needs, _) = classify(
            &[entry(
                "The.Bear.S03E02.1080p.WEB-DL.x264-GROUP",
                Decision::Adopt,
            )],
            &pool,
            None,
        );
        assert_eq!(needs[0].suggestions[0].media_item_id, bear.id);
        assert!(needs[0].suggestions[0].confidence > 0.3);
        assert!(
            needs[0].suggestions[0]
                .match_reason
                .starts_with("Title similarity: ")
        );

        // A category-scoped exclusion keeps suggestions for a manual pull.
        let (_, external) = classify(
            &[entry(
                "The.Bear.S03E02.1080p.WEB-DL.x264-GROUP",
                Decision::ExcludedByCategory,
            )],
            &pool,
            None,
        );
        assert_eq!(external[0].suggestions[0].media_item_id, bear.id);

        // An ignored client is not scored.
        let (_, external) = classify(
            &[entry(
                "The.Bear.S03E02.1080p.WEB-DL.x264-GROUP",
                Decision::ExcludedByIgnore,
            )],
            &pool,
            None,
        );
        assert!(external[0].suggestions.is_empty());
    }

    #[test]
    fn classify_carries_status_fields_and_stable_ids() {
        let mut first = status("hash-a", "ubuntu-24.04-desktop-amd64.iso");
        first.state = DownloadState::Seeding;
        first.progress = 12.5;
        first.save_path = "/downloads".to_owned();
        let entries = vec![("qbit".to_owned(), first.clone(), Decision::Adopt)];
        let (_, external) = classify(&entries, &empty_pool(), None);
        let torrent = &external[0];
        assert_eq!(torrent.client_name, "qbit");
        assert_eq!(torrent.client_id, "hash-a");
        assert_eq!(torrent.title, "ubuntu-24.04-desktop-amd64.iso");
        assert_eq!(torrent.status, DownloadState::Seeding);
        assert_eq!(torrent.progress, 12.5);
        assert_eq!(torrent.size, 1_000_000);
        assert_eq!(torrent.save_path, "/downloads");
        assert_eq!(torrent.id, stable_id("qbit", "hash-a"));

        let (_, again) = classify(&entries, &empty_pool(), None);
        assert_eq!(again[0].id, torrent.id);

        // The same client id in two clients gets two different ids.
        let (_, two_clients) = classify(
            &[
                ("qbit".to_owned(), first.clone(), Decision::Adopt),
                ("transmission".to_owned(), first, Decision::Adopt),
            ],
            &empty_pool(),
            None,
        );
        assert_ne!(two_clients[0].id, two_clients[1].id);
    }

    #[test]
    fn suggestions_rank_by_confidence_and_respect_the_limit() {
        let matrix = movie(Uuid::new_v4(), "The Matrix", Some(1999));
        let matrix_reloaded = movie(Uuid::new_v4(), "The Matrix Reloaded", Some(2003));
        let bear = show(Uuid::new_v4(), "The Bear");
        let pool = CandidatePool {
            movies: vec![matrix.clone(), matrix_reloaded],
            tv_shows: vec![bear],
        };
        let info = parse_release("The.Matrix.1999.1080p.BluRay.x264-GROUP").unwrap();
        let suggestions = find_top_candidates_in(&pool, &info, 3);
        assert_eq!(suggestions[0].media_item_id, matrix.id);

        // An unknown-type release scores both pools.
        let unknown = parse_release("The Bear 1080p").unwrap();
        let suggestions = find_top_candidates_in(&pool, &unknown, 3);
        assert!(suggestions.len() <= 3);
        assert!(suggestions.iter().all(|s| s.confidence > 0.3));

        let limited = find_top_candidates_in(
            &CandidatePool {
                movies: vec![
                    movie(Uuid::new_v4(), "The Matrix", Some(1999)),
                    movie(Uuid::new_v4(), "The Matrix", Some(1999)),
                ],
                tv_shows: Vec::new(),
            },
            &info,
            1,
        );
        assert_eq!(limited.len(), 1);
    }
}

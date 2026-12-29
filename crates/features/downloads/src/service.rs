//! The download client service facade, shared state and activity helpers.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_events::EventBus;
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_http::AppState;
use mydia_indexers::service::IndexersService;
use mydia_jobs::Jobs;
use mydia_library::Library;
use mydia_library::hooks::LibraryPathDirectory;
use mydia_net::{Client, Egress};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::built_in::BuiltIn;
use crate::clients::{AdapterConfig, ClientError};
use crate::history::DEFAULT_CLIENT_STATUS_WAIT;
use crate::model::{ClientConfig, ClientType, DownloadStatus, HealthResult};

/// How long a health result is cached (Elixir `ClientHealth.@cache_ttl`).
pub(crate) const HEALTH_TTL_SECONDS: u64 = 300;

#[derive(Debug, Clone)]
pub(crate) struct CachedHealth {
    pub result: HealthResult,
    pub at: Instant,
}

/// The last torrent listing a client answered with, for bounded polls
/// (Elixir `Mydia.Downloads.ClientStatusCache`).
#[derive(Debug, Clone)]
pub(crate) struct CachedClientStatuses {
    pub torrents: HashMap<String, DownloadStatus>,
    pub fetched_at: DateTime<Utc>,
}

/// Cheap-to-clone service over the slice's tables, config and jobs.
#[derive(Clone)]
pub struct Downloads {
    pub(crate) db: Db,
    pub(crate) config: ConfigHandle,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) events: EventBus,
    pub(crate) jobs: Jobs,
    pub(crate) health: Arc<Mutex<HashMap<String, CachedHealth>>>,
    pub(crate) status_cache: Arc<Mutex<HashMap<String, CachedClientStatuses>>>,
    pub(crate) external_scan: Arc<Mutex<crate::external_torrents::ExternalScan>>,
    pub(crate) seedbox: Arc<crate::seedbox::SeedboxState>,
    pub(crate) debrid: Arc<crate::clients::debrid::DebridState>,
    pub(crate) debrid_startup_jitter_max: Duration,
    pub(crate) status_wait: Duration,
    pub(crate) health_scheduler: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    /// Library roots for re-match destination resolution (`TargetResolver`)
    /// and path-mapping suggestion roots; configured from the settings hook
    /// in `start` (and by `from_state`), absent in tests that do not wire it.
    pub(crate) library_paths: Arc<OnceLock<Arc<dyn LibraryPathDirectory>>>,
    /// The server's indexers service, whose Cardigann engines are the running
    /// ones; configured in `start` (and by `from_state`), absent in tests that
    /// do not wire it.
    indexers: Arc<OnceLock<Arc<IndexersService>>>,
    /// The built-in torrent client, off until its manager starts it.
    pub(crate) built_in: BuiltIn,
    /// One lock per download whose file selection is being changed.
    pub(crate) selection_locks: crate::torrent_files::SelectionLocks,
    /// Listed torrents waiting for the operator's choice of files.
    pub(crate) file_previews: crate::file_preview::FilePreviews,
}

impl Downloads {
    pub fn new(db: Db, config: ConfigHandle, clock: Arc<dyn Clock>, events: EventBus) -> Self {
        let jobs = Jobs::new(db.clone(), clock.clone());
        let built_in = BuiltIn::new(events.clone());
        Self {
            built_in,
            selection_locks: Arc::default(),
            file_previews: Arc::default(),
            db,
            config,
            clock,
            events,
            jobs,
            health: Arc::default(),
            status_cache: Arc::default(),
            external_scan: Arc::default(),
            seedbox: Arc::default(),
            debrid: Arc::default(),
            debrid_startup_jitter_max: Duration::ZERO,
            status_wait: DEFAULT_CLIENT_STATUS_WAIT,
            health_scheduler: Arc::default(),
            library_paths: Arc::new(OnceLock::new()),
            indexers: Arc::new(OnceLock::new()),
        }
    }

    /// Override the bounded poll deadline (Elixir
    /// `:client_status_wait_ms`, default 2 s); tests shorten it.
    #[must_use]
    pub fn with_client_status_wait(mut self, wait: Duration) -> Self {
        self.status_wait = wait;
        self
    }

    /// Spread post-restart debrid fetches across this window (Elixir
    /// `Fetcher.@startup_jitter_max_ms`); tests keep it zero.
    #[must_use]
    pub(crate) fn with_debrid_startup_jitter(mut self, max: Duration) -> Self {
        self.debrid_startup_jitter_max = max;
        self
    }

    /// Use the shared service registered by `provide`, with the server's
    /// waking `Jobs` handle when one is present.
    pub fn from_state(state: &AppState) -> Self {
        let jobs = state.services.get::<Jobs>().map_or_else(
            || Jobs::new(state.db.clone(), state.clock.clone()),
            |jobs| (*jobs).clone(),
        );
        if let Some(service) = state.services.get::<Downloads>() {
            let mut service = (*service).clone();
            service.jobs = jobs;
            service.configure_library_paths(state.services.get::<dyn LibraryPathDirectory>());
            service.configure_indexers(state.services.get::<IndexersService>());
            service
        } else {
            let service = Self::new(
                state.db.clone(),
                state.config.clone(),
                state.clock.clone(),
                state.events.clone(),
            )
            .with_jobs(jobs);
            service.configure_library_paths(state.services.get::<dyn LibraryPathDirectory>());
            service.configure_indexers(state.services.get::<IndexersService>());
            service
        }
    }

    /// Attaches the library-path hook once (`start` and `from_state`), shared
    /// with every clone (the registered `DownloadsImporter` included).
    pub(crate) fn configure_library_paths(&self, paths: Option<Arc<dyn LibraryPathDirectory>>) {
        if let Some(paths) = paths {
            let _ = self.library_paths.set(paths);
        }
    }

    /// Attaches the server's indexers service once, shared with every clone
    /// like the library paths. Not in `provide`, which may run before the
    /// indexers slice has registered it.
    pub(crate) fn configure_indexers(&self, indexers: Option<Arc<IndexersService>>) {
        if let Some(indexers) = indexers {
            let _ = self.indexers.set(indexers);
        }
    }

    /// The server's indexers service. Without one, a service of its own, which
    /// can only grab with the built-in Cardigann engine.
    pub(crate) fn indexers(&self) -> Arc<IndexersService> {
        if let Some(indexers) = self.indexers.get() {
            return indexers.clone();
        }
        tracing::warn!(
            "Downloads has no shared indexers service, so this grab uses the built-in Cardigann \
             engine whatever the setting says"
        );
        Arc::new(IndexersService::new(
            self.db.clone(),
            self.config.clone(),
            self.clock.clone(),
            self.events.clone(),
        ))
    }

    /// The built-in torrent client.
    #[must_use]
    pub fn built_in(&self) -> &BuiltIn {
        &self.built_in
    }

    /// Uses `built_in` instead of the service's own handle (tests).
    #[must_use]
    pub fn with_built_in(mut self, built_in: BuiltIn) -> Self {
        self.built_in = built_in;
        self
    }

    #[must_use]
    pub fn with_jobs(mut self, jobs: Jobs) -> Self {
        self.jobs = jobs;
        self
    }

    /// Uses `paths` for re-match destination resolution
    /// (`Mydia.Library.TargetResolver`) and path-mapping suggestion roots.
    #[must_use]
    pub fn with_library_paths(self, paths: Arc<dyn LibraryPathDirectory>) -> Self {
        let _ = self.library_paths.set(paths);
        self
    }

    pub(crate) fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    /// The `indexers` egress client (`Mydia.Net.Egress`), used for indexer
    /// downloads (`.torrent`/NZB/magnet resolution) and nothing else.
    pub(crate) fn indexer_net(&self) -> Client {
        Client::for_category(Egress::Indexers, &self.config.current())
    }

    /// A client config's adapter connection details with the egress clients
    /// attached: `indexers` for adapters that may still fetch an indexer URL,
    /// `other` for the debrid providers' internet APIs.
    #[must_use]
    pub fn adapter_config(&self, config: &ClientConfig) -> AdapterConfig {
        let mut adapter = config.adapter_config();
        adapter.indexer_client = Some(self.indexer_net());
        if config.client_type == ClientType::Debrid {
            adapter.other_client =
                Some(Client::for_category(Egress::Other, &self.config.current()));
        }
        adapter
    }

    /// `Client.get_status/2` for a configured client, the synchronous status
    /// read (queue re-verify, import `save_path` resolution). A debrid client
    /// synthesizes it from the Mydia download row as `Debrid.get_status/2`
    /// does: a ready job reports the local fetcher's `downloading` progress,
    /// or `completed` with the `save_path` the fetcher wrote.
    ///
    /// # Errors
    ///
    /// The adapter's error, such as `not_found` for a job the client lost.
    pub async fn client_status(
        &self,
        config: &ClientConfig,
        client_id: &str,
    ) -> Result<DownloadStatus, ClientError> {
        let adapter_config = self.adapter_config(config);
        if config.client_type == ClientType::Debrid {
            return crate::clients::debrid::debrid_status(self, &adapter_config, client_id).await;
        }
        crate::clients::adapter_for(config.client_type)
            .get_status(&adapter_config, client_id)
            .await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "activity fields mirror Mydia.Events.create_event/1's keyword arguments"
    )]
    pub(crate) fn emit_activity(
        &self,
        kind: &str,
        actor_type: &str,
        actor_id: &str,
        resource_type: &str,
        resource_id: Option<Uuid>,
        severity: Severity,
        metadata: Value,
    ) {
        self.events.publish(ActivityRecord {
            category: "downloads".to_owned(),
            kind: kind.to_owned(),
            actor_type: Some(actor_type.to_owned()),
            actor_id: Some(actor_id.to_owned()),
            resource_type: Some(resource_type.to_owned()),
            resource_id,
            severity,
            metadata,
        });
    }

    pub(crate) async fn emit_download_event(
        &self,
        kind: &str,
        download: &crate::entities::downloads::Model,
        actor_type: &str,
        actor_id: &str,
        severity: Severity,
        extra: Value,
    ) {
        let media_item_id = download.media_item_id.as_ref().map(|id| id.0);
        let resource_type = if media_item_id.is_some() {
            "media_item"
        } else {
            "download"
        };
        let resource_id = media_item_id.or(Some(download.id.0));
        let mut metadata = json!({
            "title": download.title,
            "download_client": download.download_client,
            "download_id": download.id.0,
        });
        if let Some(media_id) = media_item_id {
            if let (Some(media_id), Some(object)) = (Some(media_id), metadata.as_object_mut()) {
                object.insert("media_item_id".to_owned(), json!(media_id));
            }
            // `Events.maybe_add_media_context/2`: the media title and type.
            let library = Library::new(self.db.clone(), self.clock.clone(), self.events.clone());
            if let Ok(items) = library.api_items(&[media_id]).await
                && let Some(item) = items.into_iter().next()
                && let Some(object) = metadata.as_object_mut()
            {
                object.insert("media_title".to_owned(), json!(item.title));
                object.insert("media_type".to_owned(), json!(item.kind));
            }
        }
        if let (Some(extra_object), Some(object)) = (extra.as_object(), metadata.as_object_mut()) {
            for (key, value) in extra_object {
                object.insert(key.clone(), value.clone());
            }
        }
        match kind {
            "download.completed" => {
                self.events
                    .publish(crate::events::DownloadCompleted::from_row(
                        download,
                        "completed",
                    ));
            }
            "download.failed" => {
                let mut event = crate::events::DownloadFailed::from_row(download, "failed");
                if let Some(message) = metadata
                    .get("error_message")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                {
                    event = event.with_error_message(message);
                }
                self.events.publish(event);
            }
            _ => {}
        }
        self.emit_activity(
            kind,
            actor_type,
            actor_id,
            resource_type,
            resource_id,
            severity,
            metadata,
        );
    }

    /// `Events.download_adopted/2`: the activity entry for a torrent the
    /// untracked-torrent scan adopted into the library, attributed to
    /// `system`/`download_monitor`, resource the matched media item, with the
    /// match confidence next to the download metadata.
    pub async fn record_download_adopted(
        &self,
        download: &crate::entities::downloads::Model,
        confidence: f64,
    ) {
        self.emit_download_event(
            "download.adopted",
            download,
            "system",
            "download_monitor",
            Severity::Info,
            json!({ "match_confidence": confidence }),
        )
        .await;
    }
}

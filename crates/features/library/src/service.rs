//! The `Library` service: the library slice's public API for other slices.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use mydia_config::{Config, ConfigHandle};
use mydia_core::clock::Clock;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::types::DbUuid;
use mydia_db::{Db, DbError};
use mydia_events::EventBus;
use mydia_http::AppState;
use mydia_quality::QualityDirectory;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _};
use uuid::Uuid;

use crate::entities::media_files;
use crate::files::{PlayableFile, generated_media_base};
use crate::hooks::{
    AddPreferences, DownloadActivity, DownloadImporter, EpisodeKeeps, FavoriteState,
    LibraryPathDirectory, MediaNfoWriter, MediaServerNotifier, MetadataLookup, RequestAutoApprover,
    SectionExclusions, SubtitleRemoval, SubtitleTracks, TorrentRemoval, UpgradeBackoffs,
    UpgradeDownloads, UpgradeJobFactory, WatchState,
};
use crate::storage::backends::{BackendError, runtime_backends};
use crate::storage::{
    BackendConfig, Source, Storage, StorageBackends, StorageError, StorageErrorKind,
};

/// Errors from the `library` service API.
#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    /// A database statement failed.
    #[error(transparent)]
    Db(#[from] DbError),
    /// The download activity hook failed.
    #[error("download activity: {0}")]
    DownloadActivity(String),
    /// The library paths hook failed.
    #[error("library paths: {0}")]
    LibraryPaths(String),
    /// The watch state hook failed.
    #[error("watch state: {0}")]
    WatchState(String),
    /// The section exclusions hook failed.
    #[error("sections: {0}")]
    Sections(String),
    /// The favorites hook failed.
    #[error("favorites: {0}")]
    Favorites(String),
    /// The requests hook failed.
    #[error("requests: {0}")]
    Requests(String),
    /// No such item or episode, or the principal may not see it.
    #[error("Media item not found")]
    NotFound,
    /// The movie or episode is visible but has no version file to play.
    #[error("No media files available")]
    NoFiles,
    /// The principal may not edit media.
    #[error("You do not have permission to edit media")]
    Forbidden,
    /// A value was refused (the message says why).
    #[error("{0}")]
    Invalid(String),
    /// A conflicting resource or state (e.g. an import run already active).
    #[error("{0}")]
    Conflict(String),
    /// An external dependency or provider is unavailable.
    #[error("{0}")]
    Unavailable(String),
    /// A step of a file operation failed.
    #[error("{0}")]
    Internal(String),
    /// The upgrade domain's own failure (a trash move, a hook, a DB step).
    #[error("upgrade: {0}")]
    Upgrades(String),
}

impl From<sea_orm::DbErr> for LibraryError {
    fn from(err: sea_orm::DbErr) -> Self {
        LibraryError::Db(DbError::Query(err))
    }
}

impl Classify for LibraryError {
    fn kind(&self) -> ErrorKind {
        match self {
            LibraryError::Db(err) => err.kind(),
            LibraryError::DownloadActivity(_)
            | LibraryError::LibraryPaths(_)
            | LibraryError::WatchState(_)
            | LibraryError::Sections(_)
            | LibraryError::Favorites(_)
            | LibraryError::Requests(_)
            | LibraryError::Internal(_)
            | LibraryError::Upgrades(_) => ErrorKind::Internal,
            LibraryError::NotFound | LibraryError::NoFiles => ErrorKind::NotFound,
            LibraryError::Forbidden => ErrorKind::Forbidden,
            LibraryError::Invalid(_) => ErrorKind::Invalid,
            LibraryError::Conflict(_) => ErrorKind::Conflict,
            LibraryError::Unavailable(_) => ErrorKind::Unavailable,
        }
    }
}

/// A generated-media base registered in `Services`, which
/// [`Library::from_state`] uses instead of [`generated_media_base`] (tests
/// point it at a temporary directory).
#[derive(Debug, Clone)]
pub struct GeneratedMediaBase(pub PathBuf);

/// The library service. Cheap to clone; handlers build it per request.
#[derive(Clone)]
pub struct Library {
    pub(crate) db: Db,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) activity: Option<Arc<dyn DownloadActivity>>,
    pub(crate) paths: Option<Arc<dyn LibraryPathDirectory>>,
    pub(crate) watch: Option<Arc<dyn WatchState>>,
    pub(crate) favorites: Option<Arc<dyn FavoriteState>>,
    pub(crate) sections: Option<Arc<dyn SectionExclusions>>,
    pub(crate) episode_keeps: Option<Arc<dyn EpisodeKeeps>>,
    pub(crate) quality: Option<Arc<dyn QualityDirectory>>,
    pub(crate) subtitles: Option<Arc<dyn SubtitleTracks>>,
    pub(crate) subtitle_removal: Option<Arc<dyn SubtitleRemoval>>,
    pub(crate) torrent_removal: Option<Arc<dyn TorrentRemoval>>,
    pub(crate) metadata: Option<Arc<dyn MetadataLookup>>,
    pub(crate) download_importer: Option<Arc<dyn DownloadImporter>>,
    pub(crate) media_server_notifier: Option<Arc<dyn MediaServerNotifier>>,
    pub(crate) add_preferences: Option<Arc<dyn AddPreferences>>,
    pub(crate) request_auto_approver: Option<Arc<dyn RequestAutoApprover>>,
    pub(crate) nfo_writer: Option<Arc<dyn MediaNfoWriter>>,
    pub(crate) events: EventBus,
    pub(crate) generated_base: PathBuf,
    /// Storage backends declared by YAML or the environment.
    pub(crate) runtime_backends: Arc<Vec<BackendConfig>>,
    /// `MYDIA_TRASH_DIR`: one trash root for every local library.
    pub(crate) trash_dir: Option<PathBuf>,
    /// Default `media.movies_path` and `media.tv_path` from config.
    pub(crate) default_movies_path: Option<String>,
    pub(crate) default_tv_path: Option<String>,
    /// The live configuration, for settings an add resolves per request.
    pub(crate) config: Option<ConfigHandle>,
    /// Search-backoff hook for upgrade eligibility (`indexers`).
    pub(crate) upgrade_backoffs: Option<Arc<dyn UpgradeBackoffs>>,
    /// Download/blacklist hook for upgrade eligibility and finalize
    /// (`downloads`).
    pub(crate) upgrade_downloads: Option<Arc<dyn UpgradeDownloads>>,
    /// Upgrade worker job builders (`indexers`).
    pub(crate) upgrade_jobs: Option<Arc<dyn UpgradeJobFactory>>,
    /// The kernel jobs handle, for enqueueing `UpgradeFinalize` and
    /// `UpgradeSweep` from analysis and audio-preference changes.
    pub(crate) jobs: Option<Arc<mydia_jobs::Jobs>>,
}

impl Library {
    /// `events` receives the edit events (`ItemUpdated`) and the audit
    /// records (`ActivityRecord`); it is required so neither can be dropped.
    pub fn new(db: Db, clock: Arc<dyn Clock>, events: EventBus) -> Self {
        Self {
            db,
            clock,
            activity: None,
            paths: None,
            watch: None,
            favorites: None,
            sections: None,
            episode_keeps: None,
            quality: None,
            subtitles: None,
            subtitle_removal: None,
            torrent_removal: None,
            metadata: None,
            download_importer: None,
            media_server_notifier: None,
            add_preferences: None,
            request_auto_approver: None,
            nfo_writer: None,
            events,
            generated_base: generated_media_base(),
            runtime_backends: Arc::new(Vec::new()),
            trash_dir: None,
            default_movies_path: None,
            default_tv_path: None,
            config: None,
            upgrade_backoffs: None,
            upgrade_downloads: None,
            upgrade_jobs: None,
            jobs: None,
        }
    }

    /// The service over `db`/`clock`/`events` and `config`, with no SDK hook
    /// attachments (used by slices that only need its storage paths).
    pub fn from_parts(
        db: Db,
        clock: Arc<dyn Clock>,
        events: EventBus,
        config: &ConfigHandle,
    ) -> Self {
        let mut lib = Self::new(db, clock, events);
        lib.apply_config(config);
        lib
    }

    fn apply_config(&mut self, config: &ConfigHandle) {
        let current = config.current();
        self.runtime_backends = Arc::new(runtime_backends(&current));
        self.trash_dir = current
            .env_with_prefix("MYDIA_TRASH_DIR")
            .get("MYDIA_TRASH_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        self.default_movies_path = match current.typed(&crate::settings::MOVIES_PATH) {
            Some(serde_json::Value::String(s)) if !s.is_empty() => Some(s),
            _ => None,
        };
        self.default_tv_path = match current.typed(&crate::settings::TV_PATH) {
            Some(serde_json::Value::String(s)) if !s.is_empty() => Some(s),
            _ => None,
        };
        self.config = Some(config.clone());
    }

    /// The current config, when this service was built over one.
    pub(crate) fn config(&self) -> Option<Arc<Config>> {
        self.config.as_ref().map(ConfigHandle::current)
    }

    /// The service over the server's state, with every hook registered in
    /// `state.services` ([`DownloadActivity`], [`LibraryPathDirectory`],
    /// [`WatchState`], [`SectionExclusions`]).
    pub fn from_state(state: &AppState) -> Self {
        let mut lib = Self::from_parts(
            state.db.clone(),
            state.clock.clone(),
            state.events.clone(),
            &state.config,
        );
        lib.activity = state.services.get::<dyn DownloadActivity>();
        lib.paths = state.services.get::<dyn LibraryPathDirectory>();
        lib.watch = state.services.get::<dyn WatchState>();
        lib.favorites = state.services.get::<dyn FavoriteState>();
        lib.sections = state.services.get::<dyn SectionExclusions>();
        lib.episode_keeps = state.services.get::<dyn EpisodeKeeps>();
        lib.quality = state.services.get::<dyn QualityDirectory>();
        lib.subtitles = state.services.get::<dyn SubtitleTracks>();
        lib.subtitle_removal = state.services.get::<dyn SubtitleRemoval>();
        lib.torrent_removal = state.services.get::<dyn TorrentRemoval>();
        lib.metadata = state.services.get::<dyn MetadataLookup>();
        lib.download_importer = state.services.get::<dyn DownloadImporter>();
        lib.media_server_notifier = state.services.get::<dyn MediaServerNotifier>();
        lib.add_preferences = state.services.get::<dyn AddPreferences>();
        lib.request_auto_approver = state.services.get::<dyn RequestAutoApprover>();
        lib.nfo_writer = state.services.get::<dyn MediaNfoWriter>();
        lib.upgrade_backoffs = state.services.get::<dyn UpgradeBackoffs>();
        lib.upgrade_downloads = state.services.get::<dyn UpgradeDownloads>();
        lib.upgrade_jobs = state.services.get::<dyn UpgradeJobFactory>();
        lib.jobs = state.services.get::<mydia_jobs::Jobs>();
        if let Some(base) = state.services.get::<GeneratedMediaBase>() {
            lib.generated_base.clone_from(&base.0);
        }
        lib
    }

    /// Collects every local library's trash under `dir` (`MYDIA_TRASH_DIR`).
    #[must_use]
    pub fn with_trash_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.trash_dir = dir;
        self
    }

    /// Uses `backends` as the storage backends YAML and the environment
    /// declare (`from_state` reads them from the config).
    #[must_use]
    pub fn with_storage_backends(mut self, backends: Vec<BackendConfig>) -> Self {
        self.runtime_backends = Arc::new(backends);
        self
    }

    /// The storage backend service (stored and declared backends).
    pub fn storage_backends(&self) -> StorageBackends {
        StorageBackends::from_parts(
            self.db.clone(),
            self.clock.clone(),
            self.runtime_backends.clone(),
        )
    }

    /// The storage facade over [`storage_backends`](Self::storage_backends).
    pub fn storage(&self) -> Storage {
        Storage::from_backends(self.storage_backends())
    }

    /// Where a playable file's bytes are: its local path, or its object in
    /// an S3 backend (`Storage.source/1`). A file without a library root or
    /// relative path is `NotFound` ("no resolvable location").
    pub async fn file_source(&self, file: &PlayableFile) -> Result<Source, StorageError> {
        match (&file.library_root, &file.relative_path) {
            (Some(root), Some(rel)) => self.storage().source(root, rel).await,
            _ => Err(StorageError::new(
                StorageErrorKind::NotFound,
                format!("media file {} has no resolvable location", file.id),
            )),
        }
    }

    /// Uses `paths` for library roots and the GraphQL libraries. Without
    /// one, no file has a local path and there are no libraries.
    #[must_use]
    pub fn with_library_paths(mut self, paths: Arc<dyn LibraryPathDirectory>) -> Self {
        self.paths = Some(paths);
        self
    }

    /// `Settings.derive_tv_metadata_source/0`: series/mixed libraries'
    /// `tv_metadata_source` values, unique; none means `tvdb`, one value
    /// wins, conflicting values mean `None`.
    pub async fn derive_tv_metadata_source(&self) -> Option<String> {
        let Some(paths) = &self.paths else {
            return Some("tvdb".to_owned());
        };
        let Ok(list) = paths.list().await else {
            return Some("tvdb".to_owned());
        };
        let mut sources: Vec<String> = list
            .into_iter()
            .filter(|p| matches!(p.r#type.as_str(), "series" | "mixed"))
            .filter_map(|p| p.tv_metadata_source)
            .collect();
        sources.sort();
        sources.dedup();
        match sources.len() {
            0 => Some("tvdb".to_owned()),
            1 => sources.into_iter().next(),
            _ => None,
        }
    }

    /// Reads generated media (hosted posters, trickplay files) under `base`
    /// instead of [`generated_media_base`].
    #[must_use]
    pub fn with_generated_media_base(mut self, base: PathBuf) -> Self {
        self.generated_base = base;
        self
    }

    /// Uses `watch` for the listing rows' playback progress. Without one,
    /// no row has progress.
    #[must_use]
    pub fn with_watch_state(mut self, watch: Arc<dyn WatchState>) -> Self {
        self.watch = Some(watch);
        self
    }

    /// Uses `favorites` for whether another user's collection holds an item
    /// (`Deletion.in_use?/2`). Without one no other collection holds it.
    #[must_use]
    pub fn with_favorite_state(mut self, favorites: Arc<dyn FavoriteState>) -> Self {
        self.favorites = Some(favorites);
        self
    }

    /// Uses `sections` for what exclusive sections claim away from the
    /// built-in listings and counts. Without one, nothing is claimed.
    #[must_use]
    pub fn with_section_exclusions(mut self, sections: Arc<dyn SectionExclusions>) -> Self {
        self.sections = Some(sections);
        self
    }

    /// Uses `prefs` for a user's per-field add preferences
    /// (`Media.AddDefaults.resolve/3`'s user layer). Without one, adds skip
    /// that layer.
    #[must_use]
    pub fn with_add_preferences(mut self, prefs: Arc<dyn AddPreferences>) -> Self {
        self.add_preferences = Some(prefs);
        self
    }

    /// Uses `approver` to approve pending media requests matching a newly
    /// added item (`MediaRequests.auto_approve_matching_requests/2`).
    /// Without one, adds approve no requests.
    #[must_use]
    pub fn with_request_auto_approver(mut self, approver: Arc<dyn RequestAutoApprover>) -> Self {
        self.request_auto_approver = Some(approver);
        self
    }

    /// Uses `writer` for `.nfo` sidecars (`Mydia.Metadata.NfoWriter`).
    /// Without one, no NFO is written.
    #[must_use]
    pub fn with_media_nfo_writer(mut self, writer: Arc<dyn MediaNfoWriter>) -> Self {
        self.nfo_writer = Some(writer);
        self
    }

    /// Uses `quality` for quality profile names in catalog exports.
    #[must_use]
    pub fn with_quality_directory(mut self, quality: Arc<dyn QualityDirectory>) -> Self {
        self.quality = Some(quality);
        self
    }

    /// Uses `backoffs` for upgrade candidate eligibility
    /// (`Mydia.Upgrades.backed_off_ids/1` etc).
    #[must_use]
    pub fn with_upgrade_backoffs(mut self, backoffs: Arc<dyn UpgradeBackoffs>) -> Self {
        self.upgrade_backoffs = Some(backoffs);
        self
    }

    /// Uses `downloads` for upgrade candidate eligibility and finalize.
    #[must_use]
    pub fn with_upgrade_downloads(mut self, downloads: Arc<dyn UpgradeDownloads>) -> Self {
        self.upgrade_downloads = Some(downloads);
        self
    }

    /// Uses `factory` to build the upgrade worker jobs.
    #[must_use]
    pub fn with_upgrade_jobs(mut self, factory: Arc<dyn UpgradeJobFactory>) -> Self {
        self.upgrade_jobs = Some(factory);
        self
    }

    /// Uses `jobs` to enqueue `UpgradeFinalize` and `UpgradeSweep`.
    #[must_use]
    pub fn with_jobs(mut self, jobs: Arc<mydia_jobs::Jobs>) -> Self {
        self.jobs = Some(jobs);
        self
    }

    /// Uses `subtitles` for sidecar subtitle path tracking and repointing.
    #[must_use]
    pub fn with_subtitle_tracks(mut self, subtitles: Arc<dyn SubtitleTracks>) -> Self {
        self.subtitles = Some(subtitles);
        self
    }

    /// Uses `activity` for download state (the listing's `downloading`
    /// status, the calendar's in-flight files and delete's client torrents).
    /// Without one, nothing is downloading and there are no download rows.
    #[must_use]
    pub fn with_download_activity(mut self, activity: Arc<dyn DownloadActivity>) -> Self {
        self.activity = Some(activity);
        self
    }

    /// Uses `torrent_removal` for client-torrent cleanup inside an item delete
    /// transaction (`Deletion.enqueue_client_removals/2`).
    #[must_use]
    pub fn with_torrent_removal(mut self, torrent_removal: Arc<dyn TorrentRemoval>) -> Self {
        self.torrent_removal = Some(torrent_removal);
        self
    }

    /// Uses `hook` to plan and remove subtitle sidecars when an item is
    /// deleted from disk (`DiskRemoval`).
    #[must_use]
    pub fn with_subtitle_removal(mut self, hook: Arc<dyn SubtitleRemoval>) -> Self {
        self.subtitle_removal = Some(hook);
        self
    }

    /// Uses `notifier` for native media-server rescans after imports, moves
    /// and re-matches (`MediaServerNotifier.notify_all/1`).
    #[must_use]
    pub fn with_media_server_notifier(mut self, notifier: Arc<dyn MediaServerNotifier>) -> Self {
        self.media_server_notifier = Some(notifier);
        self
    }

    /// Uses `metadata` for external provider lookups and candidate matching.
    #[must_use]
    pub fn with_metadata_lookup(mut self, metadata: Arc<dyn MetadataLookup>) -> Self {
        self.metadata = Some(metadata);
        self
    }

    /// Uses `keeps` to carry Smart Space episode keeps to seasons before a
    /// provider switch deletes episodes.
    #[must_use]
    pub fn with_episode_keeps(mut self, keeps: Arc<dyn EpisodeKeeps>) -> Self {
        self.episode_keeps = Some(keeps);
        self
    }

    /// Uses `importer` for `Mydia.Jobs.MediaImport` and `Mydia.Jobs.MediaRematch`.
    #[must_use]
    pub fn with_download_importer(mut self, importer: Arc<dyn DownloadImporter>) -> Self {
        self.download_importer = Some(importer);
        self
    }

    /// Samples up to `sample` of the library's `media_files` that have a
    /// `relative_path` and counts how many exist under `new_root`, returning
    /// `(checked, found)`. Ports the sampling in Elixir's
    /// `LibraryPaths.validate_new_library_path/2` (local paths only; a
    /// leading `/` on the relative path is ignored, as `Path.join/2` does).
    pub async fn files_reachable_under(
        &self,
        library_path_id: Uuid,
        new_root: &Path,
        sample: usize,
    ) -> Result<(usize, usize), LibraryError> {
        let limit = u64::try_from(sample).unwrap_or(u64::MAX);
        let relative: Vec<Option<String>> = media_files::Entity::find()
            .select_only()
            .column(media_files::Column::RelativePath)
            .filter(media_files::Column::LibraryPathId.eq(DbUuid(library_path_id)))
            .filter(media_files::Column::RelativePath.is_not_null())
            .limit(limit)
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let mut found = 0;
        for rel in relative.iter().flatten() {
            let candidate = new_root.join(rel.trim_start_matches('/'));
            if tokio::fs::metadata(&candidate).await.is_ok() {
                found += 1;
            }
        }
        Ok((relative.len(), found))
    }

    /// Notifies enabled native media servers to rescan
    /// (`MediaServerNotifier.notify_all/1`); a failure is logged and never
    /// affects the caller.
    pub(crate) async fn notify_media_servers(&self, path: Option<&str>) {
        let Some(hook) = &self.media_server_notifier else {
            return;
        };
        if let Err(error) = hook.notify_all(path).await {
            tracing::warn!(%error, "Failed to notify media servers");
        }
    }

    /// Approves pending media requests matching a newly added item
    /// (`MediaRequests.auto_approve_matching_requests/2`); a failure is
    /// logged and never affects the caller.
    #[allow(
        clippy::similar_names,
        reason = "TMDB and TVDB provider ids are distinct"
    )]
    pub(crate) async fn auto_approve_matching_requests(
        &self,
        media_type: &str,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
        media_item_id: Uuid,
        approved_by: Option<Uuid>,
    ) {
        let Some(hook) = &self.request_auto_approver else {
            return;
        };
        match hook
            .auto_approve(media_type, tmdb_id, tvdb_id, media_item_id, approved_by)
            .await
        {
            Ok(0) => {}
            Ok(count) => tracing::info!(
                media_item_id = %media_item_id,
                count,
                "Auto-approved pending media requests for a new library item"
            ),
            Err(error) => tracing::warn!(
                media_item_id = %media_item_id,
                %error,
                "Failed to auto-approve pending media requests"
            ),
        }
    }

    /// [`auto_approve_matching_requests`](Self::auto_approve_matching_requests)
    /// inside the caller's transaction.
    #[allow(
        clippy::similar_names,
        reason = "TMDB and TVDB provider ids are distinct"
    )]
    pub(crate) async fn auto_approve_matching_requests_in(
        &self,
        txn: &sea_orm::DatabaseTransaction,
        media_type: &str,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
        media_item_id: Uuid,
        approved_by: Option<Uuid>,
    ) {
        let Some(hook) = &self.request_auto_approver else {
            return;
        };
        match hook
            .auto_approve_in(
                txn,
                media_type,
                tmdb_id,
                tvdb_id,
                media_item_id,
                approved_by,
            )
            .await
        {
            Ok(0) => {}
            Ok(count) => tracing::info!(
                media_item_id = %media_item_id,
                count,
                "Auto-approved pending media requests for a new library item"
            ),
            Err(error) => tracing::warn!(
                media_item_id = %media_item_id,
                %error,
                "Failed to auto-approve pending media requests"
            ),
        }
    }

    /// Writes `.nfo` sidecars for `media_item_id` (`NfoWriter.maybe_write_nfos/1`);
    /// a failure is logged and never affects the caller.
    pub async fn write_media_nfos(&self, media_item_id: Uuid) {
        let Some(hook) = &self.nfo_writer else {
            return;
        };
        if let Err(error) = hook.maybe_write_nfos(self, media_item_id).await {
            tracing::warn!(media_item_id = %media_item_id, %error, "NFO export failed");
        }
    }

    /// The root of every stored library path, disabled ones included,
    /// through the library paths hook (none without it).
    pub async fn all_library_roots(&self) -> Result<Vec<String>, LibraryError> {
        match &self.paths {
            Some(paths) => Ok(paths
                .all_roots()
                .await
                .map_err(LibraryError::LibraryPaths)?
                .into_iter()
                .map(|(_, root)| root)
                .collect()),
            None => Ok(Vec::new()),
        }
    }

    /// Whether a storage backend (stored, or declared by YAML or the
    /// environment) is named `name` (`get_storage_backend_by_name/1`).
    pub async fn storage_backend_exists(&self, name: &str) -> Result<bool, LibraryError> {
        self.storage_backends()
            .exists(name)
            .await
            .map_err(|e| match e {
                BackendError::Db(e) => LibraryError::Db(e),
                other => LibraryError::Invalid(other.to_string()),
            })
    }
}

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
    AddPreferences, DownloadActivity, DownloadImporter, LibraryPathDirectory, MediaServerNotifier,
    MetadataLookup, SectionExclusions, SubtitleRemoval, SubtitleTracks, TorrentRemoval, WatchState,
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
            | LibraryError::Sections(_) => ErrorKind::Internal,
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
    pub(crate) sections: Option<Arc<dyn SectionExclusions>>,
    pub(crate) quality: Option<Arc<dyn QualityDirectory>>,
    pub(crate) subtitles: Option<Arc<dyn SubtitleTracks>>,
    pub(crate) subtitle_removal: Option<Arc<dyn SubtitleRemoval>>,
    pub(crate) torrent_removal: Option<Arc<dyn TorrentRemoval>>,
    pub(crate) metadata: Option<Arc<dyn MetadataLookup>>,
    pub(crate) download_importer: Option<Arc<dyn DownloadImporter>>,
    pub(crate) media_server_notifier: Option<Arc<dyn MediaServerNotifier>>,
    pub(crate) add_preferences: Option<Arc<dyn AddPreferences>>,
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
            sections: None,
            quality: None,
            subtitles: None,
            subtitle_removal: None,
            torrent_removal: None,
            metadata: None,
            download_importer: None,
            media_server_notifier: None,
            add_preferences: None,
            events,
            generated_base: generated_media_base(),
            runtime_backends: Arc::new(Vec::new()),
            trash_dir: None,
            default_movies_path: None,
            default_tv_path: None,
            config: None,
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
        lib.sections = state.services.get::<dyn SectionExclusions>();
        lib.quality = state.services.get::<dyn QualityDirectory>();
        lib.subtitles = state.services.get::<dyn SubtitleTracks>();
        lib.subtitle_removal = state.services.get::<dyn SubtitleRemoval>();
        lib.torrent_removal = state.services.get::<dyn TorrentRemoval>();
        lib.metadata = state.services.get::<dyn MetadataLookup>();
        lib.download_importer = state.services.get::<dyn DownloadImporter>();
        lib.media_server_notifier = state.services.get::<dyn MediaServerNotifier>();
        lib.add_preferences = state.services.get::<dyn AddPreferences>();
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

    /// Uses `sections` for what exclusive sections claim away from the
    /// built-in listings and counts. Without one, nothing is claimed.
    #[must_use]
    pub fn with_section_exclusions(mut self, sections: Arc<dyn SectionExclusions>) -> Self {
        self.sections = Some(sections);
        self
    }

    /// Uses `quality` for quality profile names in catalog exports.
    #[must_use]
    pub fn with_quality_directory(mut self, quality: Arc<dyn QualityDirectory>) -> Self {
        self.quality = Some(quality);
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

    /// Uses `torrent_removal` for client-torrent cleanup after an item delete
    /// (`Deletion.enqueue_client_removals/2`).
    #[must_use]
    pub fn with_torrent_removal(mut self, torrent_removal: Arc<dyn TorrentRemoval>) -> Self {
        self.torrent_removal = Some(torrent_removal);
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

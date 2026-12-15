//! The `Library` service: the library slice's public API for other slices.

use std::path::Path;
use std::sync::Arc;

use mydia_core::clock::Clock;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::types::DbUuid;
use mydia_db::{Db, DbError};
use mydia_events::EventBus;
use sea_orm::{
    ColumnTrait as _, EntityTrait as _, PaginatorTrait as _, QueryFilter as _, QuerySelect as _,
};
use uuid::Uuid;

use crate::entities::{media_files, storage_backends};
use crate::hooks::DownloadActivity;

/// Errors from the `library` service API.
#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    /// A database statement failed.
    #[error(transparent)]
    Db(#[from] DbError),
    /// The download activity hook failed.
    #[error("download activity: {0}")]
    DownloadActivity(String),
    /// No such item or episode, or the principal may not see it.
    #[error("Media item not found")]
    NotFound,
    /// The principal may not edit media.
    #[error("You do not have permission to edit media")]
    Forbidden,
    /// A value was refused (the message says why).
    #[error("{0}")]
    Invalid(String),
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
            LibraryError::DownloadActivity(_) => ErrorKind::Internal,
            LibraryError::NotFound => ErrorKind::NotFound,
            LibraryError::Forbidden => ErrorKind::Forbidden,
            LibraryError::Invalid(_) => ErrorKind::Invalid,
        }
    }
}

/// The library service. Cheap to clone; handlers build it per request.
#[derive(Clone)]
pub struct Library {
    pub(crate) db: Db,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) activity: Option<Arc<dyn DownloadActivity>>,
    pub(crate) events: Option<EventBus>,
}

impl Library {
    pub fn new(db: Db, clock: Arc<dyn Clock>) -> Self {
        Self {
            db,
            clock,
            activity: None,
            events: None,
        }
    }

    /// Publishes edit events (`ItemUpdated`, audit `ActivityRecord`s) on
    /// `events`. Without a bus, edits publish nothing.
    #[must_use]
    pub fn with_events(mut self, events: EventBus) -> Self {
        self.events = Some(events);
        self
    }

    /// Uses `activity` for download state (the listing's `downloading`
    /// status). Without one, nothing is downloading.
    #[must_use]
    pub fn with_download_activity(mut self, activity: Arc<dyn DownloadActivity>) -> Self {
        self.activity = Some(activity);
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

    /// Whether a `storage_backends` row is named `name`.
    pub async fn storage_backend_exists(&self, name: &str) -> Result<bool, LibraryError> {
        let count = storage_backends::Entity::find()
            .filter(storage_backends::Column::Name.eq(name))
            .count(self.db.conn())
            .await?;
        Ok(count > 0)
    }
}

//! `Mydia.Jobs.MediaImport.Failure`: error classification, user-facing
//! messages (`format_import_error/2`), terminal-failure rules and the retry
//! backoff schedule.

use crate::imports::media_import::ImportContext;

/// Exponential backoff schedule in seconds
/// (`Failure.@backoff_schedule`): 1 min, 5 min, 15 min, 1 hour, 4 h, 12 h, 24 h.
pub const BACKOFF_SCHEDULE: [u64; 7] = [60, 300, 900, 3600, 14_400, 43_200, 86_400];

/// `Failure.calculate_backoff/1`.
pub fn calculate_backoff(attempt: i32) -> u64 {
    let index = usize::try_from(attempt.saturating_sub(1)).unwrap_or(usize::MAX);
    BACKOFF_SCHEDULE
        .get(index)
        .copied()
        .unwrap_or(BACKOFF_SCHEDULE[BACKOFF_SCHEDULE.len() - 1])
}

/// A failed import, in Elixir's `{:error, reason}` shapes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    NoClient,
    ClientError,
    NoFiles,
    TooManyConflicts(String),
    ScopedFilesMissing(usize),
    SavePathIsDownloadRoot(String),
    PathMappingMismatch(String),
    PathNotFound(String),
    PathNotAccessible(String),
    DestinationNotAccessible(String),
    NoLibraryPath,
    NoImportableFiles,
    PartialImport,
    PartialImportReason(Box<ImportError>),
    #[expect(dead_code, reason = "kept for an unexpected-exception import failure")]
    ImportException(String),
    DownloadNotCompleted,
    LibraryTypeMismatch,
    DatabaseError,
    AllFilesUnresolved,
    FileNotFound,
    /// The files are still on the seedbox. Not a failure: the import waits.
    RemoteFetchPending,
    /// The files will not come from the seedbox. The fetch recorded why.
    RemoteFetchFailed,
    Storage(String),
    Other(String),
}

impl ImportError {
    /// Elixir's `inspect/1` text, as stored on the job and in `Outcome` reasons.
    pub fn inspect(&self) -> String {
        match self {
            Self::NoClient => ":no_client".into(),
            Self::ClientError => ":client_error".into(),
            Self::NoFiles => ":no_files".into(),
            Self::TooManyConflicts(path) => format!("{{:too_many_conflicts, {}}}", quoted(path)),
            Self::ScopedFilesMissing(count) => format!("{{:scoped_files_missing, {count}}}"),
            Self::SavePathIsDownloadRoot(path) => {
                format!("{{:save_path_is_download_root, {}}}", quoted(path))
            }
            Self::PathMappingMismatch(path) => {
                format!("{{:path_mapping_mismatch, {}}}", quoted(path))
            }
            Self::PathNotFound(path) => format!("{{:path_not_found, {}}}", quoted(path)),
            Self::PathNotAccessible(path) => format!("{{:path_not_accessible, {}}}", quoted(path)),
            Self::DestinationNotAccessible(path) => {
                format!("{{:destination_not_accessible, {}}}", quoted(path))
            }
            Self::NoLibraryPath => ":no_library_path".into(),
            Self::NoImportableFiles => ":no_importable_files".into(),
            Self::PartialImport => ":partial_import".into(),
            Self::PartialImportReason(inner) => {
                format!("{{:partial_import, {}}}", inner.inspect())
            }
            Self::ImportException(message) => format!("{{:import_exception, {}}}", quoted(message)),
            Self::DownloadNotCompleted => ":download_not_completed".into(),
            Self::LibraryTypeMismatch => ":library_type_mismatch".into(),
            Self::DatabaseError => ":database_error".into(),
            Self::AllFilesUnresolved => ":all_files_unresolved".into(),
            Self::FileNotFound => ":file_not_found".into(),
            Self::RemoteFetchPending => ":remote_fetch_pending".into(),
            Self::RemoteFetchFailed => ":remote_fetch_failed".into(),
            Self::Storage(reason) | Self::Other(reason) => reason.clone(),
        }
    }

    /// `Failure.failure_reason_tag/1`: the structured tag stored in
    /// `import_failure_reason`.
    pub fn failure_reason_tag(&self) -> Option<&'static str> {
        Some(match self {
            Self::NoClient => "no_client",
            Self::ClientError => "client_error",
            Self::NoFiles => "no_files",
            Self::TooManyConflicts(_) => "too_many_conflicts",
            Self::ScopedFilesMissing(_) => "scoped_files_missing",
            Self::SavePathIsDownloadRoot(_) => "save_path_is_download_root",
            Self::PathMappingMismatch(_) => "path_mapping_mismatch",
            Self::PathNotFound(_) => "path_not_found",
            Self::PathNotAccessible(_) => "path_not_accessible",
            Self::DestinationNotAccessible(_) => "destination_not_accessible",
            Self::NoLibraryPath => "no_library_path",
            Self::NoImportableFiles => "no_importable_files",
            Self::PartialImport | Self::PartialImportReason(_) => "partial_import",
            Self::ImportException(_) => "import_exception",
            Self::DownloadNotCompleted => "download_not_completed",
            Self::LibraryTypeMismatch => "library_type_mismatch",
            Self::DatabaseError => "database_error",
            Self::AllFilesUnresolved => "all_files_unresolved",
            Self::FileNotFound => "file_not_found",
            Self::RemoteFetchPending => "remote_fetch_pending",
            Self::RemoteFetchFailed => "remote_fetch_failed",
            Self::Storage(_) | Self::Other(_) => return None,
        })
    }

    /// `Failure.failure_reported_path/1`: the client-reported path stored in
    /// `import_reported_path` for path-bearing failures.
    pub fn reported_path(&self) -> Option<&str> {
        match self {
            Self::TooManyConflicts(path)
            | Self::SavePathIsDownloadRoot(path)
            | Self::PathMappingMismatch(path)
            | Self::PathNotFound(path)
            | Self::PathNotAccessible(path)
            | Self::DestinationNotAccessible(path) => Some(path),
            _ => None,
        }
    }

    /// `Failure.terminal_failure?/2`: a failure no retry can fix.
    pub fn is_terminal(&self, attempt: i32) -> bool {
        match self {
            Self::NoImportableFiles
            | Self::PathMappingMismatch(_)
            | Self::SavePathIsDownloadRoot(_)
            | Self::TooManyConflicts(_) => true,
            Self::PathNotFound(_)
            | Self::PathNotAccessible(_)
            | Self::ScopedFilesMissing(_)
            | Self::NoClient
            | Self::AllFilesUnresolved
            | Self::PartialImport
            | Self::PartialImportReason(_) => attempt >= 3,
            _ => false,
        }
    }

    /// `Failure.format_error_detail/1`, compact for the partial-import message.
    fn format_error_detail(&self) -> String {
        match self {
            Self::ImportException(message) => first_line(message),
            Self::PathNotFound(_)
            | Self::PathNotAccessible(_)
            | Self::DestinationNotAccessible(_)
            | Self::PathMappingMismatch(_)
            | Self::SavePathIsDownloadRoot(_) => self
                .failure_reason_tag()
                .unwrap_or("error")
                .replace('_', " "),
            Self::Other(reason) | Self::Storage(reason) => first_line(reason),
            other => other.inspect(),
        }
    }

    /// `Failure.format_import_error/2`: the user-facing message stored as
    /// `import_last_error`.
    pub fn format_import_error(&self, ctx: &ImportContext) -> String {
        let client_name = || ctx.download_client_name();
        let media_type = || ctx.media_type_name();
        match self {
            Self::NoClient => format!(
                "Download client '{}' not found in settings. Check Settings → Download Clients and verify the client is configured.",
                client_name()
            ),
            Self::ClientError => format!(
                "Cannot connect to download client '{}'. Check that the client is running and accessible from the server.",
                client_name()
            ),
            Self::NoFiles => "No files found in download location. The download may have been moved, deleted, or is still extracting. Import will retry automatically.".into(),
            Self::TooManyConflicts(path) => format!(
                "Too many different files want the same library filename: {path}. The download probably contains several releases parsed as the same episode. Check its contents before retrying."
            ),
            Self::ScopedFilesMissing(count) => format!(
                "{} listed {count} file(s) for this download, but none of them exist where Mydia looked. The client's paths likely differ from Mydia's view of the same volume — set the client's Download Directory to that folder as Mydia sees it, add a path mapping, or fix the mount.",
                ctx.download.download_client.as_deref().unwrap_or("the download client")
            ),
            Self::SavePathIsDownloadRoot(path) => format!(
                "{} reports this download's location as its own download root ({path}) instead of a folder for this release. Importing from there would pull in every other download in that directory, so it was refused. Enable per-torrent subfolders in the client, or clear the client's download directory setting in Settings → Download Clients if it is wrong.",
                ctx.download.download_client.as_deref().unwrap_or("The download client")
            ),
            Self::PathMappingMismatch(path) => format!(
                "Mydia can't access the download path: {path}. This usually means the download client's volume isn't mounted into the Mydia container at the same path. Set the client's Download Directory to that folder as Mydia sees it, add a path mapping, or fix the mount."
            ),
            Self::PathNotFound(path) => format!(
                "Download path not found: {path}. The download may have been moved, deleted, or not yet available."
            ),
            Self::PathNotAccessible(path) => format!(
                "Download path is not accessible: {path}. Check filesystem permissions and path accessibility."
            ),
            Self::DestinationNotAccessible(path) => format!(
                "Could not create the library destination directory: {path}. Check filesystem permissions and available disk space on the library volume. Import will retry automatically once the path is writable."
            ),
            Self::NoLibraryPath => format!(
                "No library configured for {}. Add a compatible library in Settings → Libraries.",
                media_type()
            ),
            Self::NoImportableFiles => format!(
                "No importable files found for {}. The download may contain only non-media files (samples, NFO, etc.).",
                media_type()
            ),
            Self::PartialImport => "Some files could not be imported. Check library path permissions and available disk space.".into(),
            Self::PartialImportReason(inner) => format!(
                "Some files could not be imported. First error: {}",
                inner.format_error_detail()
            ),
            Self::ImportException(message) => format!(
                "Unexpected error during import: {}. Import will retry automatically.",
                first_line(message)
            ),
            Self::DownloadNotCompleted => format!(
                "Download not yet complete in '{}' after waiting ~1 hour. Check the download client for errors or stalled downloads.",
                client_name()
            ),
            Self::LibraryTypeMismatch => format!(
                "Cannot import {} to the configured library. The library type doesn't match the media type (e.g., trying to add movies to a TV library).",
                media_type()
            ),
            Self::DatabaseError => "Database error while creating file records. This may be a temporary issue. Import will retry automatically.".into(),
            Self::AllFilesUnresolved => "All files unresolved".into(),
            Self::FileNotFound => "File not found".into(),
            Self::RemoteFetchPending => {
                "The files are still being fetched from the download client's host.".into()
            }
            Self::RemoteFetchFailed => {
                "The files could not be fetched from the download client's host.".into()
            }
            Self::Storage(reason) | Self::Other(reason) => first_line(reason),
        }
    }
}

fn quoted(value: &str) -> String {
    format!("{value:?}")
}

fn first_line(message: &str) -> String {
    message
        .split('\n')
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("(no details)")
        .to_owned()
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.inspect())
    }
}

//! `Mydia.Downloads.Queue.FilePreview`: a torrent's files and Mydia's
//! automatic picks, listed before a manual grab so the operator can choose
//! which files to download. Nothing is added to the client during a preview.
//!
//! Elixir keeps the preview (which can hold a `.torrent` body) in the page's
//! process and hands it back to the grab. Here the server keeps it for a while
//! under an id the page sends with its choice; a preview that is gone by then
//! (it expired, or the server restarted) is prepared again by the grab.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use mydia_indexers::hooks::FilePreviewError;
use mydia_indexers::model::{ManualFilePreview, PreviewFile, SearchResult};
use mydia_library::Library;
use mydia_library::api_items::ApiItem;
use uuid::Uuid;

use crate::clients::{adapter_for, supports_file_selection};
use crate::error::DownloadsError;
use crate::file_selection;
use crate::grab::{InitiateDownloadOptions, PreparedAdd};
use crate::model::{Protocol, TorrentFileEntry};
use crate::service::Downloads;
use crate::wanted_files::{self, WantedFiles, WantedFilesContext};

/// How long a preview is kept for its confirm.
const TTL: Duration = Duration::from_mins(30);
/// Previews kept at most; the oldest goes first.
const MAX_PREVIEWS: usize = 16;

/// A listed torrent, ready to be added with the operator's choice.
#[derive(Clone)]
pub(crate) struct FilePreview {
    /// The release it was made for; a confirm for another one ignores it.
    download_url: String,
    pub(crate) prepared: PreparedAdd,
    pub(crate) listed: Vec<TorrentFileEntry>,
    pub(crate) peers: Vec<String>,
    /// `None` when it could not be built; the confirm builds it again.
    context: Option<WantedFilesContext>,
    auto: Option<WantedFiles>,
}

/// The previews waiting for a confirm.
pub(crate) type FilePreviews = Arc<Mutex<HashMap<Uuid, (Instant, Arc<FilePreview>)>>>;

impl FilePreview {
    /// The indexes the automatic pass would download: its `only_files`, or
    /// every listed index when it kept everything (or could not decide).
    fn auto_selected(&self) -> Vec<u32> {
        match self.auto.as_ref().and_then(|auto| auto.only_files.as_ref()) {
            Some(only) if !only.is_empty() => only.clone(),
            _ => self.listed.iter().map(|file| file.index).collect(),
        }
    }
}

impl Downloads {
    /// `ClientSelection.file_choice_available?/0`: whether the client a
    /// torrent grab would use can list and select a torrent's files.
    pub async fn file_choice_available(&self) -> bool {
        match self
            .select_download_client(None, Some(Protocol::Torrent))
            .await
        {
            Ok(client) => supports_file_selection(client.client_type),
            Err(_) => false,
        }
    }

    /// `Downloads.preview_files/2`, kept for [`Self::file_preview`].
    pub(crate) async fn preview_files(
        &self,
        result: &SearchResult,
        options: &InitiateDownloadOptions,
    ) -> Result<ManualFilePreview, FilePreviewError> {
        let library = Library::new(self.db.clone(), self.clock.clone(), self.events.clone());
        let item = self
            .target_item(options, &library)
            .await
            .map_err(|error| preview_error(&error))?;
        self.check_for_duplicate_download(result, options, &library, item.as_ref())
            .await
            .map_err(|error| preview_error(&error))?;
        let preview = self
            .build_preview(result, options, &library, item.as_ref())
            .await?;
        let picks = preview.auto_selected();
        let files = preview
            .listed
            .iter()
            .map(|file| PreviewFile {
                index: file.index,
                path: file.path.clone(),
                size: file.length,
                included: picks.contains(&file.index),
                importable: file_selection::importable(&file.path),
            })
            .collect();
        let id = Uuid::new_v4();
        let mut previews = self
            .file_previews
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        previews.retain(|_, (at, _)| at.elapsed() < TTL);
        while previews.len() >= MAX_PREVIEWS {
            let oldest = previews.iter().min_by_key(|(_, (at, _))| *at);
            let Some(oldest) = oldest.map(|(id, _)| *id) else {
                break;
            };
            previews.remove(&oldest);
        }
        previews.insert(id, (Instant::now(), Arc::new(preview)));
        Ok(ManualFilePreview { id, files })
    }

    /// The listing and automatic picks for a release, without the duplicate
    /// checks.
    async fn build_preview(
        &self,
        result: &SearchResult,
        options: &InitiateDownloadOptions,
        library: &Library,
        item: Option<&ApiItem>,
    ) -> Result<FilePreview, FilePreviewError> {
        let prepared = self
            .prepare_add(result, options, item)
            .await
            .map_err(|error| preview_error(&error))?;
        if prepared.download_type == Some(Protocol::Nzb)
            || prepared.detected_type == Some(Protocol::Nzb)
            || !supports_file_selection(prepared.client.client_type)
        {
            return Err(FilePreviewError::Unsupported);
        }
        let listing = adapter_for(prepared.client.client_type)
            .list_torrent_files(
                &self.adapter_config(&prepared.client),
                prepared.input.clone(),
            )
            .await
            .map_err(|error| FilePreviewError::Failed(error.labelled()))?;
        if listing.files.is_empty() {
            return Err(FilePreviewError::NoFiles);
        }
        // Like the grab's own selection, a failure here only loses the
        // automatic picks: every file is ticked instead.
        let context = self.wanted_context(library, item, result, options).await;
        let auto = match &context {
            Some(context) => {
                self.pick_wanted(library, context, result, &listing.files)
                    .await
            }
            None => None,
        };
        Ok(FilePreview {
            download_url: result.download_url.clone(),
            prepared,
            listed: listing.files,
            peers: listing.peers,
            context,
            auto,
        })
    }

    /// The preview a confirm names, prepared again when it is gone.
    pub(crate) async fn file_preview(
        &self,
        id: Uuid,
        result: &SearchResult,
        options: &InitiateDownloadOptions,
        library: &Library,
        item: Option<&ApiItem>,
    ) -> Result<Arc<FilePreview>, DownloadsError> {
        if let Some(preview) = self.kept_preview(id, result) {
            return Ok(preview);
        }
        self.build_preview(result, options, library, item)
            .await
            .map(Arc::new)
            .map_err(|error| DownloadsError::unavailable(error.to_string()))
    }

    fn kept_preview(&self, id: Uuid, result: &SearchResult) -> Option<Arc<FilePreview>> {
        self.file_previews
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id)
            .filter(|(_, preview)| preview.download_url == result.download_url)
            .map(|(_, preview)| preview.clone())
    }

    /// Refuses a choice without an importable video while its preview is
    /// still known, before a download row exists.
    pub(crate) fn check_file_choice(
        &self,
        id: Uuid,
        indexes: &[u32],
        result: &SearchResult,
    ) -> Result<(), DownloadsError> {
        match self.kept_preview(id, result) {
            Some(preview) if !wanted_files::keeps_video(&preview.listed, indexes) => {
                Err(DownloadsError::invalid("no_importable_file"))
            }
            _ => Ok(()),
        }
    }

    /// `FilePreview.confirm/2`: the operator's choice as a selection. It never
    /// falls back to downloading everything.
    pub(crate) async fn confirm_file_choice(
        &self,
        preview: &FilePreview,
        indexes: &[u32],
        result: &SearchResult,
        options: &InitiateDownloadOptions,
        library: &Library,
        item: Option<&ApiItem>,
    ) -> Result<WantedFiles, DownloadsError> {
        let context = match &preview.context {
            Some(context) => Some(context.clone()),
            None => self.wanted_context(library, item, result, options).await,
        }
        .ok_or_else(|| DownloadsError::internal("file_selection_failed"))?;
        wanted_files::manual_for_grab(library, &context, &preview.listed, indexes)
            .await?
            .ok_or_else(|| DownloadsError::invalid("no_importable_file"))
    }
}

fn preview_error(error: &DownloadsError) -> FilePreviewError {
    match error.to_string().as_str() {
        "duplicate_download" => FilePreviewError::DuplicateDownload,
        "already_have_files" => FilePreviewError::AlreadyHaveFiles,
        message => FilePreviewError::Failed(message.to_owned()),
    }
}

//! `Mydia.Downloads.Queue.Lifecycle.initiate_download/2`,
//! `Mydia.Downloads.Grabber.grab_async/2`, and the `Queue.Duplicates` /
//! `Queue.ClientSelection` checks behind them, plus the `DownloadGrab` hook
//! implementation registered by `DownloadsFeature`.
//!
//! Order mirrors Elixir: normalize the release, reject duplicate/active grabs
//! and existing media files, check the target still exists, resolve the
//! client, add the torrent/NZB, persist the download row and metadata, emit
//! `download.initiated`, and undo a torrent the add created if the row cannot
//! be saved. Manual grabs instead insert an optimistic client-less row, run
//! that same pipeline in a background task, and publish
//! `download.grab_completed`/`download.grab_failed`/`download.grab_duplicate`.

use std::collections::HashSet;

use mydia_db::types::DbUuid;
use mydia_events::activity::Severity;
use mydia_indexers::configs::ConfigStore;
use mydia_indexers::hooks::{AutoGrabError, DownloadGrab, FilePreviewError, GrabError, GrabTarget};
use mydia_indexers::model::{
    FileChoice, GrabDownload, ManualFilePreview, ManualGrabInput, ManualGrabOutcome,
    ManualGrabTarget, SearchResult, SearchResultMetadata, TrackerTerms,
};
use mydia_indexers::sightings;
use mydia_library::Library;
use mydia_library::api_items::ApiItem;
use sea_orm::{ColumnTrait as _, Condition, EntityTrait as _, QueryFilter as _, Set};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::blacklist::{self, BanOptions, ONLY_EXTRAS};
use crate::clients::{AdapterConfig, ClientError, DownloadClient, adapter_for};
use crate::disk_guard::{self, BuiltInDisk};
use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::file_preview::FilePreview;
use crate::history::NewDownload;
use crate::model::{AddOptions, ClientConfig, Protocol, TorrentFileEntry, TorrentInput};
use crate::seeding_limits;
use crate::service::Downloads;
use crate::wanted_files::{ContextInput, WantedFiles, WantedFilesContext};

/// Season-pack context for a grab (`SearchResultMetadata.season_pack/3`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeasonPack {
    pub season_number: i32,
    pub episode_count: Option<i64>,
    pub episode_ids: Vec<Uuid>,
}

/// Options for [`Downloads::initiate_download`], mirroring the keyword list
/// `Queue.initiate_download/2` takes.
#[derive(Debug, Clone, Default)]
pub struct InitiateDownloadOptions {
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub library_path_id: Option<Uuid>,
    /// Use this client by name instead of priority selection.
    pub client_name: Option<String>,
    /// Explicit category override (wins over per-content-type and legacy).
    pub category: Option<String>,
    /// Priority atom (`Priority.t/0`); `normal` when unset
    /// (`Priority.default/0`).
    pub priority: Option<String>,
    /// Manual grabs skip the existing-media-files check.
    pub manual: bool,
    /// Refuse a release whose info hash is blacklisted (`TorrentFetch`'s
    /// `enforce_blacklist` option; automatic search grabs set it).
    pub enforce_blacklist: bool,
    pub exclude_download_id: Option<Uuid>,
    pub season_pack: Option<SeasonPack>,
    pub actor_type: Option<String>,
    pub actor_id: Option<String>,
    /// Extra download metadata merged into the built record (the upgrade
    /// target/reason patch `attach_upgrade_target/3` stamps after a grab).
    pub metadata_patch: Option<Map<String, Value>>,
    /// The operator's choice of files (`file_preview:` with `only_files:`).
    pub file_choice: Option<FileChoice>,
}

/// `Downloads.Feature`'s `DownloadGrab` implementation: an automatic search
/// job's selected result goes through `Queue.initiate_download/2`.
#[derive(Clone)]
pub struct DownloadsGrab {
    downloads: Downloads,
}

impl DownloadsGrab {
    pub fn new(downloads: Downloads) -> Self {
        Self { downloads }
    }
}

#[async_trait::async_trait]
impl DownloadGrab for DownloadsGrab {
    async fn initiate(
        &self,
        result: &SearchResult,
        target: &GrabTarget,
    ) -> Result<(), AutoGrabError> {
        let season_pack = if target.episode_id.is_none() {
            target.season_number.map(|season_number| SeasonPack {
                season_number,
                episode_count: Some(i64::try_from(target.episode_ids.len()).unwrap_or(i64::MAX)),
                episode_ids: target.episode_ids.clone(),
            })
        } else {
            None
        };
        let metadata_patch = target.upgrade_target.as_ref().map(|upgrade| {
            let mut patch = Map::new();
            patch.insert(
                "upgrade_target_media_file_id".to_owned(),
                json!(upgrade.media_file_id),
            );
            patch.insert("upgrade_reason".to_owned(), json!(upgrade.reason));
            patch
        });
        let options = InitiateDownloadOptions {
            media_item_id: target.media_item_id,
            episode_id: target.episode_id,
            season_pack,
            manual: target.manual,
            enforce_blacklist: true,
            metadata_patch,
            ..InitiateDownloadOptions::default()
        };
        self.downloads
            .initiate_download(result, &options)
            .await
            .map(|_| ())
            .map_err(|error| auto_grab_error(&error))
    }

    /// `SearchEvents.grab_opts/2` + `Grabber.grab_async/2`:
    ///
    /// - an episode context never carries season-pack metadata; a season
    ///   context tags the release as that season's pack
    ///   (`metadata = {season_pack: true, season_number}`), and any other
    ///   context clears metadata;
    /// - manually grabbed releases keep their explicit escape: the release
    ///   blacklist and the existing-media-files check do not block the grab
    ///   (an occupying download for the same target still does);
    /// - `client_name`, `category` and `library_path_id` pass through to
    ///   client selection, category routing and the download row;
    /// - the optimistic client-less row is returned before the client answers,
    ///   and the grab runs in a background task whose outcome is published as
    ///   [`crate::events::DownloadGrabCompleted`],
    ///   [`crate::events::DownloadGrabFailed`] or
    ///   [`crate::events::DownloadGrabDuplicate`].
    async fn initiate_manual(
        &self,
        request: &ManualGrabInput,
    ) -> Result<ManualGrabOutcome, GrabError> {
        let (result, options) = manual_grab_options(request);
        if let Some(choice) = &options.file_choice {
            self.downloads
                .check_file_choice(choice.preview_id, &choice.indexes, &result)
                .map_err(grab_error)?;
        }
        let row = self
            .downloads
            .grab_async(&result, &options)
            .await
            .map_err(grab_error)?;
        let metadata = blacklist::download_metadata(&row);
        Ok(ManualGrabOutcome {
            download: GrabDownload {
                id: row.id.0,
                title: row.title,
                indexer: row.indexer,
                download_url: row.download_url,
                media_item_id: row.media_item_id.map(|id| id.0),
                episode_id: row.episode_id.map(|id| id.0),
                library_path_id: row.library_path_id.map(|id| id.0),
                download_client: row.download_client,
                download_client_id: row.download_client_id,
                metadata,
                inserted_at: row.inserted_at.get(),
                updated_at: row.updated_at.get(),
            },
            target: ManualGrabTarget {
                media_item_id: options.media_item_id,
                episode_id: options.episode_id,
                season_number: options.season_pack.as_ref().map(|pack| pack.season_number),
                season_pack: options.season_pack.is_some(),
                library_path_id: options.library_path_id,
                client_name: options.client_name,
                category: options.category,
            },
        })
    }

    async fn file_choice_available(&self) -> bool {
        self.downloads.file_choice_available().await
    }

    async fn preview_files(
        &self,
        request: &ManualGrabInput,
    ) -> Result<ManualFilePreview, FilePreviewError> {
        let (result, options) = manual_grab_options(request);
        self.downloads.preview_files(&result, &options).await
    }
}

/// `SearchEvents.grab_opts/2`: the release with its season-pack metadata and
/// the options a manual grab or file preview uses.
fn manual_grab_options(request: &ManualGrabInput) -> (SearchResult, InitiateDownloadOptions) {
    let season_number = if request.episode_id.is_none() {
        request.season_number.or_else(|| {
            request
                .result
                .metadata
                .as_ref()
                .filter(|metadata| metadata.season_pack == Some(true))
                .and_then(|metadata| metadata.season_number)
        })
    } else {
        None
    };
    let season_pack = season_number.map(|season_number| SeasonPack {
        season_number,
        episode_count: None,
        episode_ids: Vec::new(),
    });
    let mut result = request.result.clone();
    result.metadata = season_pack.as_ref().map(|pack| SearchResultMetadata {
        season_pack: Some(true),
        season_number: Some(pack.season_number),
        ..SearchResultMetadata::default()
    });
    let options = InitiateDownloadOptions {
        media_item_id: request.media_item_id,
        episode_id: request.episode_id,
        library_path_id: request.library_path_id,
        client_name: request.client_name.clone(),
        category: request.category.clone(),
        manual: true,
        enforce_blacklist: false,
        season_pack,
        file_choice: request.file_choice.clone(),
        actor_type: request
            .actor_type
            .clone()
            .or_else(|| Some("user".to_owned())),
        actor_id: request
            .actor_id
            .clone()
            .or_else(|| Some("manual_search".to_owned())),
        ..InitiateDownloadOptions::default()
    };
    (result, options)
}

/// Maps a `DownloadsError` onto the indexers hook's classified grab failure.
fn grab_error(error: DownloadsError) -> GrabError {
    match error {
        DownloadsError::NotFound(message) => GrabError::NotFound(message),
        DownloadsError::Invalid(message) => GrabError::Invalid(message),
        DownloadsError::Conflict(message) | DownloadsError::Release(message) => {
            GrabError::Conflict(message)
        }
        DownloadsError::Unavailable(message) => GrabError::Unavailable(message),
        DownloadsError::Internal(message) => GrabError::Internal(message),
    }
}

/// What a failed automatic grab says about the release.
fn auto_grab_error(error: &DownloadsError) -> AutoGrabError {
    let message = error.to_string();
    match error {
        DownloadsError::Release(_) => AutoGrabError::Release(message),
        DownloadsError::Conflict(_)
            if matches!(
                message.as_str(),
                "duplicate_download"
                    | "already_have_files"
                    | "already_tracked"
                    | "import_failed"
                    | "media_item_deleted"
            ) =>
        {
            AutoGrabError::NotNeeded(message)
        }
        DownloadsError::Conflict(_) if [IN_USE, STILL_LISTED].contains(&message.as_str()) => {
            AutoGrabError::InUse(message)
        }
        // The tracker refused or lost the torrent file. That may pass, so the
        // release is not banned, but another one may be had meanwhile.
        DownloadsError::Unavailable(_) if message.starts_with("download_failed: ") => {
            AutoGrabError::Release(message)
        }
        _ => AutoGrabError::Unavailable(message),
    }
}

/// Refusal of a torrent that is downloading for another title or episode.
const IN_USE: &str = "downloading_for_another_title";
/// Refusal of a torrent an earlier download, no longer under way, still holds.
const STILL_LISTED: &str = "old_download_still_listed";

/// How long a release nobody shares stays out of searches, as one that stalled.
const NO_METADATA_BAN_DAYS: i64 = 1;

/// Download metadata: the episodes a download was grabbed for that had no file
/// when its import finished.
pub(crate) const MISSING_EPISODES: &str = "episodes_without_file";

fn episode_ids(metadata: &Value, key: &str) -> Vec<Uuid> {
    metadata
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().and_then(|id| Uuid::parse_str(id).ok()))
        .collect()
}

/// The episodes a download was grabbed for: its own, or its season pack's.
pub(crate) fn grabbed_episodes(row: &downloads::Model, metadata: &Value) -> Vec<Uuid> {
    row.episode_id.map_or_else(
        || episode_ids(metadata, "episode_ids"),
        |episode| vec![episode.0],
    )
}

/// The episodes a grab is for; empty for a film.
fn wanted_episodes(options: &InitiateDownloadOptions) -> Vec<Uuid> {
    match (options.episode_id, &options.season_pack) {
        (Some(episode), _) => vec![episode],
        (None, Some(pack)) => pack.episode_ids.clone(),
        (None, None) => Vec::new(),
    }
}

/// Whether the import of `row` failed and waits for the operator.
fn import_failed(row: &downloads::Model) -> bool {
    row.imported_at.is_none() && row.error_message.is_none() && row.import_failed_at.is_some()
}

/// Whether `row` was grabbed for everything `options` asks for.
fn same_target(row: &downloads::Model, options: &InitiateDownloadOptions) -> bool {
    let grabbed = grabbed_episodes(row, &blacklist::download_metadata(row));
    let wanted = wanted_episodes(options);
    if wanted.is_empty() {
        return grabbed.is_empty() && options.season_pack.is_none();
    }
    wanted.iter().all(|id| grabbed.contains(id))
}

/// Whether the import of `row` is known to have left every episode `options`
/// asks for without a file. One it brought and somebody deleted since does not
/// count.
fn never_had(row: &downloads::Model, options: &InitiateDownloadOptions) -> bool {
    let missing = episode_ids(&blacklist::download_metadata(row), MISSING_EPISODES);
    let wanted = wanted_episodes(options);
    !wanted.is_empty() && wanted.iter().all(|id| missing.contains(id))
}

fn library_error(error: &mydia_library::LibraryError) -> DownloadsError {
    DownloadsError::internal(error.to_string())
}

/// Season-pack context, normalized from the grab options.
fn season_pack_enabled(options: &InitiateDownloadOptions) -> bool {
    options.season_pack.is_some()
}

fn season_pack_number(options: &InitiateDownloadOptions) -> Option<i32> {
    options.season_pack.as_ref().map(|pack| pack.season_number)
}

fn season_pack_episode_ids(options: &InitiateDownloadOptions) -> Vec<Uuid> {
    options
        .season_pack
        .as_ref()
        .map(|pack| pack.episode_ids.clone())
        .unwrap_or_default()
}

fn season_pack_episode_count(options: &InitiateDownloadOptions) -> Option<i64> {
    options
        .season_pack
        .as_ref()
        .and_then(|pack| pack.episode_count)
}

/// `Downloads.ClientSelection.resolve_content_type/1`.
fn resolve_content_type(
    options: &InitiateDownloadOptions,
    item_kind: Option<&str>,
) -> Option<String> {
    if options.episode_id.is_some() {
        return Some("tv".to_owned());
    }
    if options.media_item_id.is_some() {
        return match item_kind {
            Some("movie") => Some("movie".to_owned()),
            Some("tv_show") => Some("tv".to_owned()),
            _ => None,
        };
    }
    None
}

/// `Downloads.ClientSelection.resolve_category/3`.
fn resolve_category(
    config: &ClientConfig,
    content_type: Option<&str>,
    explicit: Option<&str>,
) -> Option<String> {
    if let Some(category) = explicit {
        return Some(category.to_owned());
    }
    if let Some(content_type) = content_type {
        let mapped = config
            .categories
            .get(content_type)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty());
        if let Some(value) = mapped {
            return Some(value.to_owned());
        }
    }
    config.category.clone().filter(|value| !value.is_empty())
}

/// `Downloads.ClientSelection.supports_download_type?/2`.
fn supports_download_type(config: &ClientConfig, protocol: Option<Protocol>) -> bool {
    match protocol {
        None => true,
        Some(protocol) => adapter_for(config.client_type)
            .supported_protocols()
            .contains(&protocol),
    }
}

fn protocol_of(result: &SearchResult) -> Option<Protocol> {
    match result.download_protocol.as_deref() {
        Some(value) if value.eq_ignore_ascii_case("nzb") => Some(Protocol::Nzb),
        Some(value) if value.eq_ignore_ascii_case("torrent") => Some(Protocol::Torrent),
        _ => None,
    }
}

/// Whether the client held the torrent before an add (`created?/2`). Only a
/// magnet's info hash is known without a fetch, so URL/NZB adds are `Unknown`
/// and never undone.
enum Presence {
    Absent(String),
    Unknown,
}

async fn presence(
    adapter: &dyn DownloadClient,
    adapter_config: &AdapterConfig,
    input: &TorrentInput,
) -> Presence {
    let Some(hash) = crate::clients::torrent_hash::prepared_info_hash(input) else {
        return Presence::Unknown;
    };
    let lower = matches!(
        adapter.get_status(adapter_config, &hash).await,
        Err(error) if error.is_not_found()
    );
    let upper = matches!(
        adapter
            .get_status(adapter_config, &hash.to_ascii_uppercase())
            .await,
        Err(error) if error.is_not_found()
    );
    if lower && upper {
        Presence::Absent(hash)
    } else {
        Presence::Unknown
    }
}

fn created(presence: &Presence, client_id: &str) -> bool {
    match presence {
        Presence::Absent(hash) => client_id.eq_ignore_ascii_case(hash),
        Presence::Unknown => false,
    }
}

/// `Download.occupying/1`: imported, client-failed and terminally failed rows
/// no longer occupy their target.
fn occupying(row: &downloads::Model) -> bool {
    row.imported_at.is_none()
        && row.error_message.is_none()
        && (row.import_failed_at.is_none() || row.import_next_retry_at.is_some())
}

fn unique_client_violation(error: &DownloadsError) -> bool {
    let message = error.to_string();
    message.contains("UNIQUE constraint failed")
        || message.contains("duplicate key value violates unique constraint")
        || message.contains("downloads_download_client_download_client_id_index")
}

fn is_duplicate_error(error: &DownloadsError) -> bool {
    matches!(
        error,
        DownloadsError::Conflict(message)
            if message == "duplicate_download" || message == "already_have_files"
    )
}

/// `Grabber.format_error/1`: the message stored on a failed grab's row and
/// published with `download.grab_failed`.
fn format_grab_error(error: &DownloadsError) -> String {
    let message = error.to_string();
    let formatted = if let Some(rest) = message.strip_prefix("download_failed: ") {
        format!("Failed to fetch release: {rest}")
    } else if let Some(rest) = message.strip_prefix("client_error: ") {
        format!("Download client error: {rest}")
    } else if message == "no_clients_configured" {
        "No download clients are configured".to_owned()
    } else if let Some(name) = message.strip_prefix("client_not_found: ") {
        format!("Download client not found: {name}")
    } else {
        message
    };
    formatted.chars().take(500).collect()
}

/// The first half of a client add, ready to hand to the client
/// (`Queue.PreparedAdd`).
#[derive(Clone)]
pub(crate) struct PreparedAdd {
    pub(crate) input: TorrentInput,
    pub(crate) detected_type: Option<Protocol>,
    pub(crate) download_type: Option<Protocol>,
    pub(crate) content_type: Option<String>,
    pub(crate) client: ClientConfig,
}

/// A release the add put in a client (`ClientSelection.add_to_client/2`).
struct ClientAdd {
    client: ClientConfig,
    client_id: String,
    created: bool,
    selection: Option<WantedFiles>,
}

impl Downloads {
    /// `Grabber.grab_async/2`: insert the optimistic client-less row
    /// immediately, then run the duplicate checks, torrent fetch and client
    /// add in a background task. The task publishes `download.grab_completed`,
    /// `download.grab_failed` or `download.grab_duplicate` and records
    /// `download.initiated` on success.
    pub async fn grab_async(
        &self,
        result: &SearchResult,
        options: &InitiateDownloadOptions,
    ) -> Result<downloads::Model, DownloadsError> {
        let terms = self.effective_tracker_terms(result).await?;
        let metadata = build_download_metadata(result, options, terms.as_ref());
        let download = self
            .create_download(NewDownload {
                media_item_id: options.media_item_id,
                episode_id: options.episode_id,
                library_path_id: options.library_path_id,
                indexer: Some(result.indexer.clone()),
                title: result.title.clone(),
                download_url: Some(result.download_url.clone()),
                download_client: None,
                download_client_id: None,
                metadata: Some(metadata),
            })
            .await?;
        let service = self.clone();
        let row = download.clone();
        let result = result.clone();
        let options = options.clone();
        tokio::spawn(async move {
            service.run_grab(row, &result, &options, terms).await;
        });
        Ok(download)
    }

    /// `Grabber.run_grab/3`: the background half of `grab_async/2`.
    async fn run_grab(
        &self,
        download: downloads::Model,
        result: &SearchResult,
        options: &InitiateDownloadOptions,
        terms: Option<TrackerTerms>,
    ) {
        let library = Library::new(self.db.clone(), self.clock.clone(), self.events.clone());
        let item = match self.target_item(options, &library).await {
            Ok(item) => item,
            Err(error) => {
                self.fail_grab(&download, &error).await;
                return;
            }
        };

        let check_options = InitiateDownloadOptions {
            exclude_download_id: Some(download.id.0),
            ..options.clone()
        };
        if let Err(error) = self
            .check_for_duplicate_download(result, &check_options, &library, item.as_ref())
            .await
        {
            if is_duplicate_error(&error) {
                let reason = error.to_string();
                if let Err(delete_error) = self.delete_download(download.id.0).await {
                    tracing::warn!(
                        download_id = %download.id.0,
                        %delete_error,
                        "Could not delete duplicate optimistic grab row"
                    );
                }
                self.events.publish(crate::events::DownloadGrabDuplicate {
                    download_id: download.id.0,
                    reason,
                });
                return;
            }
            self.fail_grab(&download, &error).await;
            return;
        }

        let added = match self
            .add_to_client(result, options, &library, item.as_ref(), terms.as_ref())
            .await
        {
            Ok(added) => added,
            Err(error) => {
                self.fail_grab(&download, &error).await;
                return;
            }
        };

        let updated = match self
            .assign_client(
                &download,
                &added.client.name,
                &added.client_id,
                added.selection.as_ref(),
            )
            .await
        {
            Ok(updated) => updated,
            Err(error) => {
                if added.created {
                    let adapter = adapter_for(added.client.client_type);
                    self.undo_add(&added.client, adapter, &added.client_id)
                        .await;
                }
                if matches!(self.get_download(download.id.0).await, Ok(None)) {
                    tracing::warn!(
                        download_id = %download.id.0,
                        "Download row removed mid-grab; removing the torrent it added"
                    );
                    return;
                }
                self.fail_grab(
                    &download,
                    &DownloadsError::internal(format!("record_update_failed: {error}")),
                )
                .await;
                return;
            }
        };
        self.use_up_unblock(result, &updated).await;
        self.emit_download_initiated(&updated, options).await;
        self.events.publish(crate::events::DownloadGrabCompleted {
            download_id: updated.id.0,
        });
    }

    /// `History.update_download/2` for the client assignment, resolving a
    /// stale `(download_client, download_client_id)` holder the way
    /// `create_download_record_with_retry/4` does.
    async fn assign_client(
        &self,
        download: &downloads::Model,
        client_name: &str,
        client_id: &str,
        selection: Option<&WantedFiles>,
    ) -> Result<downloads::Model, DownloadsError> {
        match self
            .set_client_fields(download.clone(), client_name, client_id, selection)
            .await
        {
            Ok(updated) => Ok(updated),
            Err(error) if unique_client_violation(&error) => {
                let stale = downloads::Entity::find()
                    .filter(downloads::Column::DownloadClient.eq(client_name))
                    .filter(downloads::Column::DownloadClientId.eq(client_id))
                    .filter(downloads::Column::Id.ne(download.id))
                    .one(self.db.conn())
                    .await?;
                let Some(stale) = stale else {
                    return Err(error);
                };
                tracing::info!(
                    download_id = %stale.id.0,
                    title = %stale.title,
                    "Taking the torrent over from a stale download record"
                );
                self.retire_download(&stale).await?;
                self.set_client_fields(download.clone(), client_name, client_id, selection)
                    .await
            }
            Err(error) => Err(error),
        }
    }

    async fn set_client_fields(
        &self,
        download: downloads::Model,
        client_name: &str,
        client_id: &str,
        selection: Option<&WantedFiles>,
    ) -> Result<downloads::Model, DownloadsError> {
        let client_name = client_name.to_owned();
        let client_id = client_id.to_owned();
        let metadata = selection.map(|selection| {
            let mut metadata = blacklist::download_metadata(&download);
            if let (Some(object), selection) = (metadata.as_object_mut(), selection.to_metadata()) {
                for (key, value) in selection {
                    object.insert(key, value);
                }
            }
            metadata.to_string()
        });
        self.update_download(download, |active| {
            active.download_client = Set(Some(client_name));
            active.download_client_id = Set(Some(client_id));
            if let Some(metadata) = metadata.clone() {
                active.metadata = Set(Some(metadata));
            }
        })
        .await
    }

    async fn fail_grab(&self, download: &downloads::Model, error: &DownloadsError) {
        let message = format_grab_error(error);
        tracing::warn!(
            download_id = %download.id.0,
            title = %download.title,
            %message,
            "Manual grab failed"
        );
        let row_message = message.clone();
        if let Err(update_error) = self
            .update_download(download.clone(), |active| {
                active.error_message = Set(Some(row_message));
            })
            .await
        {
            tracing::warn!(
                download_id = %download.id.0,
                %update_error,
                "Could not record the failed grab on its row"
            );
        }
        self.events.publish(crate::events::DownloadGrabFailed {
            download_id: download.id.0,
            reason: message,
        });
    }

    pub(crate) async fn target_item(
        &self,
        options: &InitiateDownloadOptions,
        library: &Library,
    ) -> Result<Option<ApiItem>, DownloadsError> {
        // Resolved once; a target deleted mid-grab is reported after the
        // duplicate checks, as in Elixir.
        match options.media_item_id {
            Some(media_item_id) => Ok(library
                .api_items(&[media_item_id])
                .await
                .map_err(|error| library_error(&error))?
                .into_iter()
                .next()),
            None => Ok(None),
        }
    }

    async fn emit_download_initiated(
        &self,
        download: &downloads::Model,
        options: &InitiateDownloadOptions,
    ) {
        let actor_type = options
            .actor_type
            .clone()
            .unwrap_or_else(|| "system".to_owned());
        let actor_id = options
            .actor_id
            .clone()
            .unwrap_or_else(|| "downloads_context".to_owned());
        let mut extra = Map::new();
        if let Some(indexer) = download.indexer.clone() {
            extra.insert("indexer".to_owned(), json!(indexer));
        }
        self.emit_download_event(
            "download.initiated",
            download,
            &actor_type,
            &actor_id,
            Severity::Info,
            Value::Object(extra),
        )
        .await;
    }

    /// `Queue.initiate_download/2`: checks for duplicate/active downloads and
    /// existing media files, verifies the target still exists, selects a
    /// client, adds the release, persists the download and emits
    /// `download.initiated`.
    pub async fn initiate_download(
        &self,
        result: &SearchResult,
        options: &InitiateDownloadOptions,
    ) -> Result<downloads::Model, DownloadsError> {
        let library = Library::new(self.db.clone(), self.clock.clone(), self.events.clone());
        let item = self.target_item(options, &library).await?;

        self.check_for_duplicate_download(result, options, &library, item.as_ref())
            .await?;
        self.ensure_targets_exist(options, &library).await?;

        // Built before the add so a metadata error never leaves an orphan
        // torrent in the client.
        let terms = self.effective_tracker_terms(result).await?;
        let metadata = build_download_metadata(result, options, terms.as_ref());
        let added = self
            .add_to_client(result, options, &library, item.as_ref(), terms.as_ref())
            .await?;
        let metadata = merge_selection_metadata(metadata, added.selection.as_ref());

        let new_download = NewDownload {
            media_item_id: options.media_item_id,
            episode_id: options.episode_id,
            library_path_id: options.library_path_id,
            indexer: Some(result.indexer.clone()),
            title: result.title.clone(),
            download_url: Some(result.download_url.clone()),
            download_client: Some(added.client.name.clone()),
            download_client_id: Some(added.client_id.clone()),
            metadata: Some(metadata),
        };
        let download = match self
            .create_download_record_with_retry(new_download, &added.client.name, &added.client_id)
            .await
        {
            Ok(download) => download,
            error => {
                if added.created {
                    let adapter = adapter_for(added.client.client_type);
                    self.undo_add(&added.client, adapter, &added.client_id)
                        .await;
                }
                // The torrent of an earlier download, whose hash was not known
                // before the add. That download keeps it.
                if options.enforce_blacklist
                    && self
                        .refuse_tracked(&added.client.name, [added.client_id.clone()], options)
                        .await?
                {
                    return Err(DownloadsError::conflict(STILL_LISTED));
                }
                return error;
            }
        };

        self.use_up_unblock(result, &download).await;
        self.emit_download_initiated(&download, options).await;
        Ok(download)
    }

    /// `Queue.ClientSelection.add_to_client/2`'s prepare/select/add pipeline:
    /// prepare the torrent/NZB input, refuse a banned info hash, resolve the
    /// content type and category, select a client, list its files and choose
    /// the wanted ones, guard the disk, note whether the client already held
    /// the torrent, add it and push the tracker's seeding limits.
    async fn add_to_client(
        &self,
        result: &SearchResult,
        options: &InitiateDownloadOptions,
        library: &Library,
        item: Option<&ApiItem>,
        terms: Option<&TrackerTerms>,
    ) -> Result<ClientAdd, DownloadsError> {
        let (prepared, selection, peers, listed, list_unanswered) = match &options.file_choice {
            None => {
                let prepared = self.prepare_add(result, options, item).await?;
                let (selection, peers, listed, unanswered) = self
                    .select_files(&prepared, result, options, library, item)
                    .await;
                (prepared, selection, peers, listed, unanswered)
            }
            Some(choice) => {
                let preview = self
                    .file_preview(choice.preview_id, result, options, library, item)
                    .await?;
                let selection = self
                    .confirm_file_choice(&preview, &choice.indexes, result, options, library, item)
                    .await?;
                let FilePreview {
                    prepared,
                    peers,
                    listed,
                    ..
                } = (*preview).clone();
                (prepared, Some(selection), Some(peers), listed, false)
            }
        };
        let PreparedAdd {
            input,
            download_type,
            content_type,
            client,
            ..
        } = prepared;
        let adapter = adapter_for(client.client_type);
        let add_options = AddOptions {
            category: resolve_category(
                &client,
                content_type.as_deref(),
                options.category.as_deref(),
            ),
            title: Some(result.title.clone()),
            priority: Some(
                options
                    .priority
                    .clone()
                    .unwrap_or_else(|| crate::priority::default().to_owned()),
            ),
            only_files: add_only_files(selection.as_ref(), &listed),
            initial_peers: peers,
            ..AddOptions::default()
        };
        disk_guard::check(&client, selection.as_ref(), result, &self.built_in_disk()).await?;
        tracing::info!(
            client = %client.name,
            content_type = ?content_type,
            category = ?add_options.category,
            "Adding to download client"
        );

        let presence = presence(adapter, &self.adapter_config(&client), &input).await;
        let info_hash = crate::clients::torrent_hash::prepared_info_hash(&input);
        let client_id = match adapter
            .add_torrent(&self.adapter_config(&client), input, &add_options)
            .await
        {
            Ok(client_id) => client_id,
            // The client answered for the file list a moment ago, with the list
            // or an error, so it is what was slow.
            Err(ClientError::NoMetadata(message)) if !list_unanswered => {
                return Err(DownloadsError::unavailable(format!(
                    "client_error: {}",
                    ClientError::Timeout(message).labelled()
                )));
            }
            Err(error) => {
                return Err(self
                    .client_refusal(&error, result, options, info_hash)
                    .await);
            }
        };
        let created = created(&presence, &client_id);
        // Best effort; the removal guard applies whatever the client says.
        seeding_limits::push(adapter, &self.adapter_config(&client), &client_id, terms).await;
        tracing::info!(
            client = %client.name,
            %client_id,
            download_type = ?download_type,
            "Added release to download client"
        );
        Ok(ClientAdd {
            client,
            client_id,
            created,
            selection,
        })
    }

    /// `Queue.ClientSelection.prepare/2`: fetch the torrent or NZB, refuse a
    /// banned hash, settle the download and content type and choose the
    /// client. Nothing is added.
    pub(crate) async fn prepare_add(
        &self,
        result: &SearchResult,
        options: &InitiateDownloadOptions,
        item: Option<&ApiItem>,
    ) -> Result<PreparedAdd, DownloadsError> {
        let prepared = self
            .prepare_torrent_input(&result.download_url, Some(result.indexer.as_str()))
            .await?;
        self.refuse_banned_info_hash(&prepared.input, result, options.enforce_blacklist)
            .await?;
        let download_type = protocol_of(result).or(prepared.detected_type);
        let client = self
            .select_download_client(options.client_name.as_deref(), download_type)
            .await?;
        if options.enforce_blacklist {
            self.refuse_settled_release(&prepared.input, &client, result, options)
                .await?;
        }
        Ok(PreparedAdd {
            input: prepared.input,
            detected_type: prepared.detected_type,
            download_type,
            content_type: resolve_content_type(options, item.map(|item| item.kind.as_str())),
            client,
        })
    }

    /// The error of a client that did not take the release. An automatic grab
    /// bans the release when the torrent itself is the problem; a client that
    /// cannot be reached, or cannot work, says nothing about it.
    async fn client_refusal(
        &self,
        error: &ClientError,
        result: &SearchResult,
        options: &InitiateDownloadOptions,
        info_hash: Option<String>,
    ) -> DownloadsError {
        let message = format!("client_error: {}", error.labelled());
        let ban = match error {
            ClientError::NoMetadata(_) => Some(("no_peers", Some(NO_METADATA_BAN_DAYS))),
            ClientError::FileExists(_) => Some(("files_already_on_disk", None)),
            // The client answered and turned this torrent down.
            ClientError::InvalidTorrent(_)
            | ClientError::DuplicateTorrent(_)
            | ClientError::NotFound(_)
            | ClientError::ApiError(_)
            | ClientError::ParseError(_)
            | ClientError::Unsupported(_) => None,
            ClientError::ConnectionFailed(_)
            | ClientError::AuthenticationFailed(_)
            | ClientError::Timeout(_)
            | ClientError::Limited(_)
            | ClientError::InsufficientSpace(_)
            | ClientError::InvalidConfig(_)
            | ClientError::NetworkError(_) => return DownloadsError::unavailable(message),
        };
        if options.enforce_blacklist
            && let Some((reason, ttl_days)) = ban
        {
            let opts = BanOptions {
                ttl_days,
                ..BanOptions::default()
            };
            self.ban_result(result, info_hash, reason, opts).await;
        }
        DownloadsError::release(message)
    }

    /// Whether an earlier download that is no longer under way still holds the
    /// torrent. An import whose torrent left the client does not. An automatic
    /// grab never takes a held one over: its import may still be running, or its
    /// removal about to delete the torrent and its files, and the row does not
    /// show either.
    ///
    /// Refuses here what says more than that: the torrent is downloading, for
    /// what `options` asks for (`already_tracked`) or for something else
    /// ([`IN_USE`]), or its import for the same target failed
    /// (`import_failed`) or left files to match by hand (`unresolved_files`).
    async fn refuse_tracked(
        &self,
        client_name: &str,
        client_ids: impl IntoIterator<Item = String> + Send,
        options: &InitiateDownloadOptions,
    ) -> Result<bool, DownloadsError> {
        let Some(row) = downloads::Entity::find()
            .filter(downloads::Column::DownloadClient.eq(client_name))
            .filter(downloads::Column::DownloadClientId.is_in(client_ids))
            .one(self.db.conn())
            .await?
        else {
            return Ok(false);
        };
        if row.removal_requested_at.is_some() {
            return Ok(true);
        }
        if self.left_client(&row) {
            return Ok(false);
        }
        let same =
            row.media_item_id == options.media_item_id.map(DbUuid) && same_target(&row, options);
        if occupying(&row) {
            let reason = if same { "already_tracked" } else { IN_USE };
            return Err(DownloadsError::conflict(reason));
        }
        if same && import_failed(&row) {
            return Err(DownloadsError::conflict("import_failed"));
        }
        // The files wanted may be among those the operator has to match.
        if same && row.match_status.as_deref() == Some("unresolved_files") {
            return Err(DownloadsError::release("unresolved_files"));
        }
        Ok(true)
    }

    /// Refuses, before anything reaches the client, a release an earlier
    /// download already settled. Elixir grabbed and imported it again on every
    /// search:
    ///
    /// - its torrent belongs to a download that is still listed
    ///   (`refuse_tracked`), whatever became of that one's files;
    /// - its import failed and waits for the operator (`import_failed`);
    /// - it was imported for this very target, which still wants a file: a
    ///   film's file turned out to be an extra (`only_extras`), which bans the
    ///   release unless an admin unblocked it, or the episode was not in it
    ///   (`already_imported`), which does not.
    ///
    /// The extra is looked for even when the old download is still listed:
    /// passing the release over without a ban would choose it again at every
    /// search. Once that download left its client, a release whose imported
    /// files were deleted is grabbed again.
    async fn refuse_settled_release(
        &self,
        input: &TorrentInput,
        client: &ClientConfig,
        result: &SearchResult,
        options: &InitiateDownloadOptions,
    ) -> Result<(), DownloadsError> {
        let info_hash = crate::clients::torrent_hash::prepared_info_hash(input);
        let still_listed = match &info_hash {
            Some(hash) => {
                let ids = [hash.clone(), hash.to_ascii_uppercase()];
                self.refuse_tracked(&client.name, ids, options).await?
            }
            None => false,
        };
        // The answer when the release itself is not at fault.
        let otherwise = if still_listed {
            Err(DownloadsError::conflict(STILL_LISTED))
        } else {
            Ok(())
        };
        // An upgrade has a file already; its own checks settle the release.
        let Some(media_item_id) = options.media_item_id.filter(|_| !options.manual) else {
            return otherwise;
        };
        let earlier: Vec<downloads::Model> = downloads::Entity::find()
            .filter(downloads::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .all(self.db.conn())
            .await?
            .into_iter()
            .filter(|row| {
                same_target(row, options)
                    && blacklist::row_is_release(row, result, info_hash.as_deref())
            })
            .collect();
        if earlier.iter().any(import_failed) {
            return Err(DownloadsError::conflict("import_failed"));
        }
        let mut imported = earlier.iter().filter(|row| row.imported_at.is_some());
        if options.episode_id.is_some() || options.season_pack.is_some() {
            if still_listed {
                return otherwise;
            }
            let Some(row) = imported.find(|row| never_had(row, options)) else {
                return Ok(());
            };
            // Passed over but not banned: the same release may be what brings
            // back another episode, and the operator may still find this one
            // among the files left to match.
            return Err(DownloadsError::release(
                if row.match_status.as_deref() == Some("unresolved_files") {
                    "unresolved_files"
                } else {
                    "already_imported"
                },
            ));
        }
        let ids: Vec<Uuid> = imported.map(|row| row.id.0).collect();
        let library = Library::new(self.db.clone(), self.clock.clone(), self.events.clone());
        if !library
            .release_left_only_extras(media_item_id, &ids, info_hash.as_deref())
            .await
            .map_err(|error| library_error(&error))?
            || self.unblocked(result, info_hash.as_deref()).await?
        {
            return otherwise;
        }
        tracing::info!(
            indexer = %result.indexer,
            title = %result.title,
            "Refusing a release that brought only an extra"
        );
        self.ban_result(result, info_hash, ONLY_EXTRAS, BanOptions::default())
            .await;
        Err(DownloadsError::release(ONLY_EXTRAS))
    }

    /// `Queue.ClientSelection.select_files/6`: lists a torrent's files and
    /// decides which ones to download. Any failure means "add every file":
    /// the selection is an optimisation, never a reason to refuse a grab. The
    /// last value says that the client did not answer in time.
    async fn select_files(
        &self,
        prepared: &PreparedAdd,
        result: &SearchResult,
        options: &InitiateDownloadOptions,
        library: &Library,
        item: Option<&ApiItem>,
    ) -> (
        Option<WantedFiles>,
        Option<Vec<String>>,
        Vec<TorrentFileEntry>,
        bool,
    ) {
        let PreparedAdd {
            input,
            download_type,
            client,
            ..
        } = prepared;
        if !torrent_input_matches(input, *download_type) {
            return (None, None, Vec::new(), false);
        }
        match adapter_for(client.client_type)
            .list_torrent_files(&self.adapter_config(client), input.clone())
            .await
        {
            Ok(listing) => {
                let selection = match self.wanted_context(library, item, result, options).await {
                    Some(context) => {
                        self.pick_wanted(library, &context, result, &listing.files)
                            .await
                    }
                    None => None,
                };
                (selection, Some(listing.peers), listing.files, false)
            }
            Err(ClientError::Unsupported(_)) => (None, None, Vec::new(), false),
            Err(error) => {
                tracing::warn!(
                    title = %result.title,
                    %error,
                    "Could not list torrent files; adding every file"
                );
                (
                    None,
                    None,
                    Vec::new(),
                    matches!(error, ClientError::Timeout(_)),
                )
            }
        }
    }

    /// `WantedFiles.context_for/2`; `None` when a lookup failed.
    pub(crate) async fn wanted_context(
        &self,
        library: &Library,
        item: Option<&ApiItem>,
        result: &SearchResult,
        options: &InitiateDownloadOptions,
    ) -> Option<WantedFilesContext> {
        let input = ContextInput {
            media_item_id: options.media_item_id,
            episode_id: options.episode_id,
            metadata_season_number: season_pack_number(options)
                .or_else(|| result.metadata.as_ref().and_then(|m| m.season_number)),
            metadata_episode_ids: {
                let season_ids = season_pack_episode_ids(options);
                if season_ids.is_empty() {
                    result
                        .metadata
                        .as_ref()
                        .and_then(|m| m.episode_ids.clone())
                        .unwrap_or_default()
                } else {
                    season_ids
                }
            },
        };
        match WantedFilesContext::for_grab(library, &input, item).await {
            Ok(context) => Some(context),
            Err(error) => {
                tracing::warn!(
                    title = %result.title,
                    %error,
                    "File selection failed; adding every file"
                );
                None
            }
        }
    }

    /// `WantedFiles.select/2`; `None` when a lookup failed.
    pub(crate) async fn pick_wanted(
        &self,
        library: &Library,
        context: &WantedFilesContext,
        result: &SearchResult,
        files: &[TorrentFileEntry],
    ) -> Option<WantedFiles> {
        match crate::wanted_files::select_for_grab(library, context, files).await {
            Ok(selection) => Some(selection),
            Err(error) => {
                tracing::warn!(
                    title = %result.title,
                    %error,
                    "File selection failed; adding every file"
                );
                None
            }
        }
    }

    fn built_in_disk(&self) -> BuiltInDisk {
        self.built_in.runtime().map_or_else(
            || BuiltInDisk {
                download_path: String::new(),
                reserve_bytes: 0,
            },
            |runtime| BuiltInDisk {
                download_path: runtime.config.download_path.clone(),
                reserve_bytes: runtime.config.min_free_space_bytes,
            },
        )
    }

    async fn ensure_targets_exist(
        &self,
        options: &InitiateDownloadOptions,
        library: &Library,
    ) -> Result<(), DownloadsError> {
        if let Some(media_item_id) = options.media_item_id
            && library
                .api_items(&[media_item_id])
                .await
                .map_err(|error| library_error(&error))?
                .is_empty()
        {
            return Err(DownloadsError::conflict("media_item_deleted"));
        }
        if let Some(episode_id) = options.episode_id
            && library
                .episode_show(episode_id)
                .await
                .map_err(|error| library_error(&error))?
                .is_none()
        {
            return Err(DownloadsError::conflict("media_item_deleted"));
        }
        Ok(())
    }

    /// `Queue.Duplicates.check_for_duplicate_download/2`.
    pub(crate) async fn check_for_duplicate_download(
        &self,
        result: &SearchResult,
        options: &InitiateDownloadOptions,
        library: &Library,
        item: Option<&ApiItem>,
    ) -> Result<(), DownloadsError> {
        self.check_for_active_download(result, options, item)
            .await?;
        if options.manual {
            return Ok(());
        }
        self.check_for_existing_media_files(options, library, item)
            .await
    }

    /// `Queue.Duplicates.blocking_downloads_query/4` + the client check.
    async fn check_for_active_download(
        &self,
        result: &SearchResult,
        options: &InitiateDownloadOptions,
        item: Option<&ApiItem>,
    ) -> Result<(), DownloadsError> {
        let blocking = self.blocking_downloads(result, options, item).await?;
        if blocking.is_empty() {
            return Ok(());
        }
        if self.verify_downloads_in_client(&blocking).await? {
            let season_info = if season_pack_enabled(options) {
                season_pack_number(options)
                    .map(|season| format!(" (season {season})"))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            tracing::info!(
                media_item_id = ?options.media_item_id,
                episode_id = ?options.episode_id,
                "Skipping download - active download already exists{}",
                season_info
            );
            return Err(DownloadsError::conflict("duplicate_download"));
        }
        Ok(())
    }

    async fn blocking_downloads(
        &self,
        result: &SearchResult,
        options: &InitiateDownloadOptions,
        item: Option<&ApiItem>,
    ) -> Result<Vec<downloads::Model>, DownloadsError> {
        let mut query = downloads::Entity::find()
            .filter(downloads::Column::ImportedAt.is_null())
            .filter(downloads::Column::ErrorMessage.is_null())
            .filter(
                Condition::any()
                    .add(downloads::Column::ImportFailedAt.is_null())
                    .add(downloads::Column::ImportNextRetryAt.is_not_null()),
            );
        if let Some(exclude) = options.exclude_download_id {
            query = query.filter(downloads::Column::Id.ne(DbUuid(exclude)));
        }
        let rows = if let Some(episode_id) = options.episode_id {
            query
                .filter(downloads::Column::EpisodeId.eq(DbUuid(episode_id)))
                .all(self.db.conn())
                .await?
        } else if let Some(media_item_id) = options.media_item_id {
            if season_pack_enabled(options) {
                let season = season_pack_number(options);
                let rows = query
                    .filter(downloads::Column::MediaItemId.eq(DbUuid(media_item_id)))
                    .all(self.db.conn())
                    .await?;
                rows.into_iter()
                    .filter(|row| {
                        let metadata = blacklist::download_metadata(row);
                        metadata.get("season_pack").and_then(Value::as_bool) == Some(true)
                            && metadata
                                .get("season_number")
                                .and_then(Value::as_i64)
                                .and_then(|value| i32::try_from(value).ok())
                                == season
                    })
                    .collect()
            } else if item.is_some_and(|item| item.kind == "tv_show") {
                query
                    .filter(downloads::Column::DownloadUrl.eq(result.download_url.as_str()))
                    .all(self.db.conn())
                    .await?
            } else {
                query
                    .filter(downloads::Column::MediaItemId.eq(DbUuid(media_item_id)))
                    .all(self.db.conn())
                    .await?
            }
        } else {
            query
                .filter(downloads::Column::DownloadUrl.eq(result.download_url.as_str()))
                .all(self.db.conn())
                .await?
        };
        Ok(rows.into_iter().filter(occupying).collect())
    }

    /// `Queue.ClientSelection.verify_downloads_in_client/1`: any row still in
    /// its client blocks the grab; a row the client reports missing is marked
    /// failed and treated as stale, and a client we cannot ask counts active.
    async fn verify_downloads_in_client(
        &self,
        rows: &[downloads::Model],
    ) -> Result<bool, DownloadsError> {
        for row in rows {
            if !self.verify_single_download_in_client(row.clone()).await? {
                continue;
            }
            return Ok(true);
        }
        Ok(false)
    }

    async fn verify_single_download_in_client(
        &self,
        row: downloads::Model,
    ) -> Result<bool, DownloadsError> {
        let Some(client_name) = row.download_client.as_deref() else {
            return Ok(true);
        };
        let Some((config, _adapter)) = self.client_for_name(client_name).await? else {
            return Ok(true);
        };
        let Some(client_id) = row.download_client_id.as_deref() else {
            return Ok(true);
        };
        match self.client_status(&config, client_id).await {
            Ok(_) => Ok(true),
            Err(error) if error.is_not_found() => {
                tracing::warn!(
                    download_id = %row.id.0,
                    title = %row.title,
                    client = %client_name,
                    "Active download not found in client, marking as failed"
                );
                self.mark_download_failed(row, "Torrent no longer exists in download client")
                    .await?;
                Ok(false)
            }
            Err(error) => {
                tracing::warn!(
                    download_id = %row.id.0,
                    %error,
                    "Could not verify download in client, assuming active"
                );
                Ok(true)
            }
        }
    }

    /// `Queue.Duplicates.check_for_existing_media_files/3`.
    async fn check_for_existing_media_files(
        &self,
        options: &InitiateDownloadOptions,
        library: &Library,
        item: Option<&ApiItem>,
    ) -> Result<(), DownloadsError> {
        if let Some(episode_id) = options.episode_id {
            let filed = library
                .episodes_with_files(&[episode_id])
                .await
                .map_err(|error| library_error(&error))?;
            if !filed.is_empty() {
                tracing::info!(
                    %episode_id,
                    "Skipping download - media files already exist for episode"
                );
                return Err(DownloadsError::conflict("already_have_files"));
            }
            return Ok(());
        }
        let Some(media_item_id) = options.media_item_id else {
            return Ok(());
        };
        if season_pack_enabled(options) {
            let mut targeted = season_pack_episode_ids(options);
            if targeted.is_empty()
                && let Some(season_number) = season_pack_number(options)
            {
                let bundles = library
                    .show_bundles(&[media_item_id])
                    .await
                    .map_err(|error| library_error(&error))?;
                if let Some(bundle) = bundles.get(&media_item_id) {
                    targeted = bundle
                        .episodes
                        .iter()
                        .filter(|episode| episode.season_number == season_number)
                        .map(|episode| episode.id)
                        .collect();
                }
            }
            let wanted: HashSet<Uuid> = targeted.into_iter().collect();
            if !wanted.is_empty() {
                let ids: Vec<Uuid> = wanted.iter().copied().collect();
                let filed = library
                    .episodes_with_files(&ids)
                    .await
                    .map_err(|error| library_error(&error))?;
                if wanted.iter().all(|id| filed.contains(id)) {
                    tracing::info!(
                        media_item_id = %media_item_id,
                        season_number = ?season_pack_number(options),
                        targeted_episodes = wanted.len(),
                        "Skipping download - every episode this season pack targets already has a file"
                    );
                    return Err(DownloadsError::conflict("already_have_files"));
                }
            }
            return Ok(());
        }
        match item.map(|item| item.kind.as_str()) {
            Some("tv_show") => {
                tracing::debug!(
                    %media_item_id,
                    "Allowing download for TV show - TV shows can have multiple season downloads"
                );
                Ok(())
            }
            Some("movie") => {
                let filed = library
                    .items_with_files(&[media_item_id])
                    .await
                    .map_err(|error| library_error(&error))?;
                if !filed.is_empty() {
                    tracing::info!(
                        %media_item_id,
                        "Skipping download - media files already exist for movie"
                    );
                    return Err(DownloadsError::conflict("already_have_files"));
                }
                Ok(())
            }
            None => {
                tracing::warn!(
                    %media_item_id,
                    "Media item not found during duplicate check"
                );
                Ok(())
            }
            Some(_) => Ok(()),
        }
    }

    /// `Queue.ClientSelection.select_download_client/1`: explicit enabled
    /// client by name, else lowest priority compatible enabled client (the
    /// managed built-in wins a priority tie).
    pub(crate) async fn select_download_client(
        &self,
        client_name: Option<&str>,
        download_type: Option<Protocol>,
    ) -> Result<ClientConfig, DownloadsError> {
        if let Some(name) = client_name {
            return self
                .enabled_client_by_name(name)
                .await?
                .ok_or_else(|| DownloadsError::unavailable(format!("client_not_found: {name}")));
        }
        let client = self
            .list_client_configs()
            .await?
            .into_iter()
            .filter(|config| config.enabled && supports_download_type(config, download_type))
            .min_by(|left, right| {
                left.priority
                    .cmp(&right.priority)
                    .then_with(|| (!left.is_managed()).cmp(&(!right.is_managed())))
                    .then_with(|| left.name.cmp(&right.name))
            })
            .ok_or_else(|| DownloadsError::unavailable("no_clients_configured"))?;
        tracing::info!(
            client = %client.name,
            client_type = %client.client_type,
            priority = client.priority,
            download_type = ?download_type,
            "Selected download client"
        );
        Ok(client)
    }

    async fn effective_tracker_terms(
        &self,
        result: &SearchResult,
    ) -> Result<Option<TrackerTerms>, DownloadsError> {
        let store = ConfigStore::new(self.db.clone(), self.config.clone());
        let rules = store
            .list_tracker_rules()
            .await
            .map_err(|error| DownloadsError::internal(error.to_string()))?;
        Ok(sightings::effective_terms(
            result.terms.clone(),
            Some(result.indexer.as_str()),
            &rules,
        ))
    }

    /// `Queue.ClientSelection.create_download_record_with_retry/4`: on a
    /// unique `(download_client, download_client_id)` conflict with an import
    /// whose torrent left the client, leave that one its record and retry once.
    async fn create_download_record_with_retry(
        &self,
        new_download: NewDownload,
        client_name: &str,
        client_id: &str,
    ) -> Result<downloads::Model, DownloadsError> {
        let retry = new_download.clone();
        match self.create_download(new_download).await {
            Ok(download) => Ok(download),
            Err(DownloadsError::Conflict(message)) if message == "already_tracked" => {
                let stale = downloads::Entity::find()
                    .filter(downloads::Column::DownloadClient.eq(client_name))
                    .filter(downloads::Column::DownloadClientId.eq(client_id))
                    .one(self.db.conn())
                    .await?;
                let Some(stale) = stale.filter(|row| self.left_client(row)) else {
                    return Err(DownloadsError::Conflict(message));
                };
                tracing::info!(
                    client = %client_name,
                    %client_id,
                    download_id = %stale.id.0,
                    "Taking the torrent over from an import that left its client"
                );
                self.retire_download(&stale).await?;
                self.create_download(retry).await
            }
            Err(error) => Err(error),
        }
    }

    /// `Queue.ClientSelection.undo_add/3`: remove a torrent the add created
    /// when its download row could not be saved, unless a row tracked it in
    /// the meantime.
    async fn undo_add(&self, config: &ClientConfig, adapter: &dyn DownloadClient, client_id: &str) {
        let tracked = downloads::Entity::find()
            .filter(downloads::Column::DownloadClient.eq(config.name.as_str()))
            .filter(downloads::Column::DownloadClientId.eq(client_id))
            .one(self.db.conn())
            .await;
        match tracked {
            Ok(Some(_)) => {}
            Ok(None) => {
                match adapter
                    .remove_torrent(
                        &self.adapter_config(config),
                        client_id,
                        crate::model::RemoveOptions { delete_files: true },
                    )
                    .await
                {
                    Ok(()) => tracing::info!(
                        client = %config.name,
                        %client_id,
                        "Removed a torrent whose download record could not be saved"
                    ),
                    Err(error) => tracing::warn!(
                        client = %config.name,
                        %client_id,
                        %error,
                        "Could not remove an untracked torrent after a failed grab"
                    ),
                }
            }
            Err(error) => tracing::warn!(
                client = %config.name,
                %client_id,
                %error,
                "Could not check whether a failed grab's torrent was tracked"
            ),
        }
    }
}

/// `Queue.ClientSelection.build_download_metadata/1` plus the effective
/// tracker terms and release guid.
fn build_download_metadata(
    result: &SearchResult,
    options: &InitiateDownloadOptions,
    terms: Option<&TrackerTerms>,
) -> Value {
    let pack = season_pack_enabled(options);
    let season_number = if pack {
        season_pack_number(options)
    } else {
        None
    };
    let episode_count = if pack {
        season_pack_episode_count(options)
    } else {
        None
    };
    let episode_ids = if pack {
        season_pack_episode_ids(options)
    } else {
        Vec::new()
    };
    let quality = result.quality.as_ref().map_or(Value::Null, |quality| {
        serde_json::to_value(quality).unwrap_or(Value::Null)
    });
    let guid = result
        .guid
        .as_deref()
        .filter(|guid| !guid.is_empty())
        .map_or_else(
            || {
                blacklist::fallback_guid(
                    Some(&result.indexer),
                    Some(&result.title),
                    Some(result.size),
                )
            },
            str::to_owned,
        );
    let mut metadata = Map::new();
    metadata.insert("size".to_owned(), json!(result.size));
    metadata.insert("seeders".to_owned(), option_json(result.seeders));
    metadata.insert("leechers".to_owned(), option_json(result.leechers));
    metadata.insert("quality".to_owned(), quality);
    metadata.insert(
        "season_pack".to_owned(),
        if pack { Value::Bool(true) } else { Value::Null },
    );
    metadata.insert("season_number".to_owned(), json!(season_number));
    metadata.insert("episode_count".to_owned(), json!(episode_count));
    metadata.insert(
        "episode_ids".to_owned(),
        if pack && !episode_ids.is_empty() {
            json!(episode_ids)
        } else {
            Value::Null
        },
    );
    metadata.insert(
        "download_protocol".to_owned(),
        result
            .download_protocol
            .as_deref()
            .map_or(Value::Null, |protocol| json!(protocol)),
    );
    metadata.insert("indexer".to_owned(), json!(result.indexer));
    metadata.insert("guid".to_owned(), json!(guid));
    if let Some(terms) = terms {
        metadata.insert("tracker_terms".to_owned(), Value::Object(terms.to_map()));
    }
    if let Some(patch) = &options.metadata_patch {
        for (key, value) in patch {
            metadata.insert(key.clone(), value.clone());
        }
    }
    Value::Object(metadata)
}

/// `ClientSelection.add_only_files/2`: the indexes the add asks for. A
/// selection that keeps every file leaves `only_files` nil, but the add
/// still names every listed file: rqbit keeps an older, narrower selection on
/// a torrent it already manages unless the add asks for something explicit.
fn add_only_files(
    selection: Option<&WantedFiles>,
    listed: &[TorrentFileEntry],
) -> Option<Vec<u32>> {
    let all_listed = (!listed.is_empty()).then(|| {
        let mut indexes: Vec<u32> = listed.iter().map(|file| file.index).collect();
        indexes.sort_unstable();
        indexes
    });
    match selection {
        Some(WantedFiles {
            only_files: Some(only_files),
            ..
        }) => Some(only_files.clone()),
        Some(_) | None => all_listed,
    }
}

/// `ClientSelection.torrent_input?/2`: only a torrent input is listed; an
/// NZB is added as it is.
fn torrent_input_matches(input: &TorrentInput, download_type: Option<Protocol>) -> bool {
    match input {
        TorrentInput::Magnet(_) => {
            download_type.is_none() || download_type == Some(Protocol::Torrent)
        }
        TorrentInput::Url(_) | TorrentInput::File(_) => download_type == Some(Protocol::Torrent),
    }
}

/// `ClientSelection.create_download_record/4`'s merge of the wanted-files
/// metadata into the download metadata.
fn merge_selection_metadata(metadata: Value, selection: Option<&WantedFiles>) -> Value {
    let Some(selection) = selection else {
        return metadata;
    };
    let mut metadata = metadata;
    if let Some(object) = metadata.as_object_mut() {
        for (key, value) in selection.to_metadata() {
            object.insert(key, value);
        }
    }
    metadata
}

fn option_json<T: Into<Value>>(value: Option<T>) -> Value {
    value.map_or(Value::Null, Into::into)
}

//! `Mydia.Jobs.MediaImport.FileImport`, `Placement` and `Records`: resolving
//! the episode targets of downloaded files,
//! organizing them into the library, creating `media_files` rows, conflict
//! handling, placement metadata and source cleanup.

use std::collections::HashSet;
use std::path::Path;

use chrono::SecondsFormat;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::activity::{ActivityRecord, Severity};
use sea_orm::sea_query::Query;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, Condition, EntityTrait as _, QueryFilter as _, Set,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::ImportArgs;
use super::failure::ImportError;
use super::listing::Listing;
use super::paths;
use crate::entities::{episodes, media_file_episodes, media_files, media_items};
use crate::episode_links::add_episode_links;
use crate::hooks::{DownloadImporter, DownloadSourceFile};
use crate::maintenance::dirs::join_storage;
use crate::maintenance::namer::{self, QualityInfo};
use crate::maintenance::organizer::{self, FallbackMode, PlaceOpts};
use crate::storage::is_s3_path;
use crate::{Library, LibraryError};

const MAX_CONFLICT_SUFFIXES: usize = 10;
const JOB_FOLDER_CLUTTER_DIRS: &[&str] = &[
    "sample",
    "samples",
    "subs",
    "subtitles",
    "proof",
    "proofs",
    "extras",
    "featurettes",
    "screens",
    "screenshots",
    "covers",
];

#[derive(Debug, Clone)]
pub(crate) struct SourceFile {
    pub path: String,
    pub name: String,
    pub size: Option<i64>,
}

impl SourceFile {
    pub(crate) fn from_hook(file: DownloadSourceFile) -> Self {
        let name = Path::new(&file.path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&file.path)
            .to_owned();
        Self {
            path: file.path,
            name,
            size: file.size,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnresolvedInfo {
    pub path: String,
    pub name: String,
    pub size: Option<i64>,
    pub parsed_season: Option<i32>,
    pub parsed_episode: Option<i32>,
}

#[derive(Debug, Clone)]
pub(crate) enum FileOutcome {
    Imported(Box<media_files::Model>),
    Unresolved(UnresolvedInfo),
    Skipped,
    Error(ImportError),
}

#[derive(Debug, Clone)]
pub(crate) struct FileImportResult {
    pub outcome: FileOutcome,
    /// The episodes this file covers and the library now has.
    pub episode_ids: Vec<Uuid>,
}

impl From<FileOutcome> for FileImportResult {
    fn from(outcome: FileOutcome) -> Self {
        Self {
            outcome,
            episode_ids: Vec::new(),
        }
    }
}

/// An import attempt without failures.
#[derive(Debug, Clone, Default)]
pub(crate) struct OrganizeSuccess {
    /// The episodes the library has a file of after this attempt, placed by
    /// it or owned before.
    pub delivered_episodes: HashSet<Uuid>,
    pub placed_sources: Vec<(String, Option<i64>)>,
    pub placement: Option<Value>,
    /// This attempt left files it could not match to an episode.
    pub unresolved: bool,
}

async fn file_size(lib: &Library, path: &str) -> Result<Option<i64>, ImportError> {
    if is_s3_path(path) {
        let storage = lib.storage();
        let source = storage
            .at(path)
            .await
            .map_err(|e| ImportError::Storage(e.to_string()))?;
        let stat = source
            .stat()
            .await
            .map_err(|e| ImportError::Storage(e.to_string()))?;
        return Ok(i64::try_from(stat.size).ok());
    }
    Ok(std::fs::metadata(path)
        .ok()
        .map(|m| i64::try_from(m.len()).unwrap_or(i64::MAX)))
}

async fn destination_exists(lib: &Library, path: &str) -> Result<bool, ImportError> {
    if is_s3_path(path) {
        let storage = lib.storage();
        let source = storage
            .at(path)
            .await
            .map_err(|e| ImportError::Storage(e.to_string()))?;
        return match source.stat().await {
            Ok(_) => Ok(true),
            Err(error) if error.is_not_found() => Ok(false),
            Err(error) => Err(ImportError::Storage(error.to_string())),
        };
    }
    Ok(tokio::fs::try_exists(path).await.unwrap_or(false))
}

/// Creates `dir`, which must be inside the library: nothing is created for a
/// destination [`copy_or_move_file`] would refuse.
fn ensure_destination_dir(dir: &str, library_root: &str) -> Result<(), ImportError> {
    crate::maintenance::dirs::confine(dir, Some(library_root)).map_err(ImportError::Storage)?;
    if is_s3_path(dir) {
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(|_| ImportError::DestinationNotAccessible(dir.to_owned()))
}

async fn copy_or_move_file(
    lib: &Library,
    source: &str,
    dest: &str,
    args: &ImportArgs,
    expected_size: Option<i64>,
    library_root: &str,
) -> Result<(), ImportError> {
    let opts = PlaceOpts {
        use_hardlinks: args.use_hardlinks,
        fallback: FallbackMode::Copy,
        remove_source_after_hardlink: false,
        confine_to: Some(library_root),
        expected_size: expected_size.and_then(|s| u64::try_from(s).ok()),
    };
    organizer::place_file(&lib.storage(), source, dest, opts)
        .await
        .map(|_| ())
        .map_err(|reason| {
            if reason.starts_with("path_escape:") {
                ImportError::Other(format!("{{:path_escape, {reason:?}}}"))
            } else if reason.starts_with("destination_exists:") {
                ImportError::Other(format!("{{:destination_exists, {reason:?}}}"))
            } else {
                ImportError::Other(format!("{{:file_operation_failed, {reason:?}}}"))
            }
        })
}

/// `Paths.quality_info_from_filename/1` helper: quality and release group.
fn filename_quality(path: &str) -> (QualityInfo, Option<String>) {
    let name = Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path);
    let quality = QualityInfo::from_release_title(name);
    let base_name = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name);
    (quality, namer::extract_release_group(base_name))
}

fn relative_to_library(path: &str, library_path: &str) -> String {
    crate::maintenance::dirs::relative_to(path, library_path)
}

async fn find_media_file_by_path(
    lib: &Library,
    lp: &crate::hooks::LibraryPathData,
    path: &str,
) -> Result<Option<media_files::Model>, LibraryError> {
    let Ok(lp_id) = Uuid::parse_str(&lp.id) else {
        return Ok(None);
    };
    let rel = relative_to_library(path, &lp.path);
    Ok(media_files::Entity::find()
        .filter(media_files::Column::LibraryPathId.eq(DbUuid(lp_id)))
        .filter(media_files::Column::RelativePath.eq(&rel))
        .filter(media_files::Column::TrashedAt.is_null())
        .one(lib.db.conn())
        .await?)
}

/// The media item or episode an imported file belongs to, as
/// `(media_item_id, episode_id)`, refused when the library's type does not
/// hold that kind of media.
fn file_owner(
    ctx: &super::ImportContext,
    episode: Option<&episodes::Model>,
    library_type: &str,
) -> Result<(Option<Uuid>, Option<Uuid>), ImportError> {
    let episode_id: Option<Uuid> = episode.map(|e| e.id.0).or_else(|| {
        if episode.is_none() {
            ctx.download.episode_id
        } else {
            None
        }
    });
    let media_item_id = if episode.is_some() || ctx.download.episode_id.is_some() {
        None
    } else {
        ctx.download.media_item_id
    };
    if library_type == "movies" && episode_id.is_some() {
        return Err(ImportError::LibraryTypeMismatch);
    }
    if library_type == "series" && episode_id.is_none() && media_item_id.is_some() {
        let is_movie = ctx.item.as_ref().is_some_and(|item| item.r#type == "movie");
        if is_movie {
            return Err(ImportError::LibraryTypeMismatch);
        }
    }
    Ok((media_item_id, episode_id))
}

async fn create_media_file_record(
    lib: &Library,
    ctx: &super::ImportContext,
    path: &str,
    size: i64,
    episode: Option<&episodes::Model>,
    library_path: &crate::hooks::LibraryPathData,
) -> Result<media_files::Model, ImportError> {
    let (media_item_id, episode_id) = file_owner(ctx, episode, &library_path.r#type)?;
    if size <= 0 {
        return Err(ImportError::DatabaseError);
    }
    let now = UtcSeconds::new(lib.clock.now());
    let relative_path = relative_to_library(path, &library_path.path);
    let (quality, release_group) = filename_quality(path);
    let supersedes_media_file_id = supersede_target(lib, ctx, media_item_id, episode_id).await?;
    // Read before the row exists: a failure here is retried, and one after it
    // would leave the import without its event.
    let show = match (&ctx.item, episode.or(ctx.episode.as_ref())) {
        (None, Some(episode)) => media_items::Entity::find_by_id(episode.media_item_id)
            .one(lib.db.conn())
            .await
            .map_err(|_| ImportError::DatabaseError)?,
        _ => None,
    };
    let metadata = json!({
        "imported_from_download_id": ctx.download.id,
        "imported_at": lib.clock.now().to_rfc3339_opts(SecondsFormat::Secs, true),
        "source": quality.source,
        "release_group": release_group,
        "download_client": ctx.download.download_client,
        "download_client_id": ctx.download.download_client_id,
    });
    let model = media_files::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        media_item_id: Set(media_item_id.map(DbUuid)),
        episode_id: Set(episode_id.map(DbUuid)),
        path: Set(None),
        size: Set(Some(size)),
        quality_profile_id: Set(None),
        resolution: Set(quality.resolution.clone()),
        codec: Set(quality.codec.clone()),
        hdr_format: Set(quality.hdr_format.clone()),
        audio_codec: Set(quality.audio.clone()),
        bitrate: Set(None),
        verified_at: Set(Some(now)),
        metadata: Set(Some(metadata.to_string())),
        inserted_at: Set(now),
        updated_at: Set(now),
        library_path_id: Set(Some(DbUuid(
            Uuid::parse_str(&library_path.id).unwrap_or_else(|_| Uuid::nil()),
        ))),
        relative_path: Set(Some(relative_path.clone())),
        cover_blob: Set(None),
        sprite_blob: Set(None),
        vtt_blob: Set(None),
        preview_blob: Set(None),
        phash: Set(None),
        generated_at: Set(None),
        trashed_at: Set(None),
        analyzed_at: Set(None),
        analysis_attempts: Set(0),
        last_analysis_error: Set(None),
        supersedes_media_file_id: Set(supersedes_media_file_id.map(DbUuid)),
        segment_analysis_state: Set("pending".to_owned()),
        segments_analyzed_at: Set(None),
        segment_analysis_attempts: Set(0),
        last_segment_analysis_error: Set(None),
        fingerprint_blob: Set(None),
        dolby_vision_profile: Set(None),
        dolby_vision_bl_compat_id: Set(None),
        hdr_backfilled_at: Set(None),
        extra_kind: Set(None),
        extra_source: Set(None),
        extra_checked_at: Set(None),
        trashed_reason: Set(None),
    };
    let saved = match model.insert(lib.db.conn()).await {
        Ok(saved) => saved,
        Err(error) => {
            let text = error.to_string().to_lowercase();
            if (text.contains("unique") || text.contains("duplicate"))
                && let Some(existing) = find_media_file_by_path(lib, library_path, path).await?
            {
                return Ok(existing);
            }
            return Err(ImportError::DatabaseError);
        }
    };
    if let Some(item) = ctx.item.as_ref().or(show.as_ref()) {
        publish_file_imported(lib, item, &saved);
    }
    if let Some(episode_id) = saved.episode_id {
        add_episode_links(lib.db.conn(), saved.id, &[episode_id.0], now)
            .await
            .map_err(|_| ImportError::DatabaseError)?;
    }
    tracing::info!(
        path,
        id = %saved.id.0,
        episode_id = ?saved.episode_id,
        resolution = ?saved.resolution,
        codec = ?saved.codec,
        "Created media file record"
    );
    Ok(saved)
}

/// `Events.file_imported/4`, which Elixir defined and never called. Published
/// for a new row only, so a retry that finds the file already imported, or an
/// early import followed by the full one, reports each file once.
fn publish_file_imported(lib: &Library, item: &media_items::Model, file: &media_files::Model) {
    let file_path = file
        .relative_path
        .as_deref()
        .and_then(|path| path.rsplit('/').next())
        .unwrap_or("unknown");
    lib.events.publish(ActivityRecord {
        category: "media".to_owned(),
        kind: "media_file.imported".to_owned(),
        actor_type: Some("job".to_owned()),
        actor_id: Some("media_import".to_owned()),
        resource_type: Some("media_item".to_owned()),
        resource_id: Some(item.id.0),
        severity: Severity::Info,
        metadata: json!({
            "file_path": file_path,
            "resolution": file.resolution,
            "codec": file.codec,
            "size": file.size,
            "media_title": item.title,
            "media_type": item.r#type,
        }),
    });
}

pub(crate) async fn import_file_to_destination(
    lib: &Library,
    ctx: &super::ImportContext,
    file: &SourceFile,
    episode: Option<&episodes::Model>,
    dest_dir: &str,
    library_path: &crate::hooks::LibraryPathData,
    args: &ImportArgs,
) -> Result<media_files::Model, ImportError> {
    ensure_destination_dir(dest_dir, &library_path.path)?;
    let final_filename = paths::generate_filename(ctx, episode, &file.name, args.rename_files);
    let dest_path = join_storage(dest_dir, &final_filename);
    if destination_exists(lib, &dest_path).await? {
        tracing::warn!(source = %file.path, dest = %dest_path, "File already exists at destination");
        match find_media_file_by_path(lib, library_path, &dest_path).await {
            Ok(Some(existing)) => {
                let upgrade_id = ctx
                    .download
                    .metadata
                    .as_ref()
                    .and_then(|m| m.get("upgrade_target_media_file_id"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if upgrade_id.as_deref() == Some(existing.id.0.to_string().as_str()) {
                    import_onto_upgrade_target(
                        lib,
                        ctx,
                        file,
                        &dest_path,
                        &existing,
                        episode,
                        library_path,
                        args,
                    )
                    .await
                } else {
                    match reusable(lib, ctx, file, &dest_path, existing).await? {
                        Some(existing) => Ok(existing),
                        None => {
                            place_conflicting_file(
                                lib,
                                ctx,
                                file,
                                &dest_path,
                                episode,
                                library_path,
                                args,
                            )
                            .await
                        }
                    }
                }
            }
            Ok(None) => {
                handle_file_conflict(lib, ctx, file, &dest_path, episode, library_path, args).await
            }
            Err(e) => Err(ImportError::from_library(e)),
        }
    } else {
        import_into_free_destination(lib, ctx, file, &dest_path, episode, library_path, args).await
    }
}

impl ImportError {
    fn from_library(error: LibraryError) -> Self {
        match error {
            LibraryError::Db(_) => ImportError::DatabaseError,
            other => ImportError::Storage(other.to_string()),
        }
    }
}

impl From<LibraryError> for ImportError {
    fn from(error: LibraryError) -> Self {
        match error {
            LibraryError::Db(_) => ImportError::DatabaseError,
            other => ImportError::Storage(other.to_string()),
        }
    }
}

async fn import_into_free_destination(
    lib: &Library,
    ctx: &super::ImportContext,
    file: &SourceFile,
    dest_path: &str,
    episode: Option<&episodes::Model>,
    library_path: &crate::hooks::LibraryPathData,
    args: &ImportArgs,
) -> Result<media_files::Model, ImportError> {
    let size = source_size(lib, file).await?.unwrap_or(0);
    copy_or_move_file(
        lib,
        &file.path,
        dest_path,
        args,
        Some(size),
        &library_path.path,
    )
    .await?;
    create_media_file_record(lib, ctx, dest_path, size, episode, library_path).await
}

/// The library file at the destination, when it is this one. The same content
/// (by size) is: a retry, or the release downloaded again. So is a file this
/// download placed itself that was edited in the library since. Anything else
/// is another release of the same name and goes beside it.
///
/// The returned row carries the size found on disk, which the recorded one
/// may lag behind, so that a consumed source is removed only when the library
/// really has its content.
async fn reusable(
    lib: &Library,
    ctx: &super::ImportContext,
    file: &SourceFile,
    dest_path: &str,
    existing: media_files::Model,
) -> Result<Option<media_files::Model>, ImportError> {
    let size = source_size(lib, file).await?;
    let on_disk = file_size(lib, dest_path).await?;
    let same = size.is_some() && size == on_disk;
    let placed_before =
        imported_from(&existing, ctx.download.id) && (size.is_none() || size == existing.size);
    if !same && !placed_before {
        return Ok(None);
    }
    tracing::info!(path = %dest_path, "Reusing existing media file");
    Ok(Some(media_files::Model {
        size: on_disk,
        ..existing
    }))
}

async fn source_size(lib: &Library, file: &SourceFile) -> Result<Option<i64>, ImportError> {
    match file.size {
        Some(size) => Ok(Some(size)),
        None => file_size(lib, &file.path).await,
    }
}

/// Whether an import of this download created the row.
fn imported_from(file: &media_files::Model, download_id: Uuid) -> bool {
    file.metadata
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|metadata| {
            let id = metadata.get("imported_from_download_id")?.as_str()?;
            Uuid::parse_str(id).ok()
        })
        == Some(download_id)
}

#[expect(
    clippy::too_many_arguments,
    reason = "mirrors FileImport/Placement arguments"
)]
async fn import_onto_upgrade_target(
    lib: &Library,
    ctx: &super::ImportContext,
    file: &SourceFile,
    dest_path: &str,
    existing: &media_files::Model,
    episode: Option<&episodes::Model>,
    library_path: &crate::hooks::LibraryPathData,
    args: &ImportArgs,
) -> Result<media_files::Model, ImportError> {
    let size = source_size(lib, file).await?.unwrap_or(0);
    match file_size(lib, dest_path).await? {
        Some(existing_size) if existing_size == size => {
            // `Upgrades.blacklist_redundant_upgrade/2`: the release imported
            // onto the very file it targeted at the same size, so no new row
            // exists for UpgradeFinalize to reject. Blacklist it (season
            // packs are skipped inside the hook) or the sweep re-grabs it
            // every night.
            let _ = lib
                .blacklist_redundant_upgrade(ctx.download.id, existing.id.0)
                .await;
            tracing::info!(path = %dest_path, "Reusing existing upgrade target of the same size");
            tracing::info!(path = %dest_path, "Reusing existing media file");
            Ok(media_files::Model {
                size: Some(size),
                ..existing.clone()
            })
        }
        Some(_) => {
            place_conflicting_file(lib, ctx, file, dest_path, episode, library_path, args).await
        }
        None => Err(ImportError::DatabaseError),
    }
}

async fn handle_file_conflict(
    lib: &Library,
    ctx: &super::ImportContext,
    file: &SourceFile,
    dest_path: &str,
    episode: Option<&episodes::Model>,
    library_path: &crate::hooks::LibraryPathData,
    args: &ImportArgs,
) -> Result<media_files::Model, ImportError> {
    let size = source_size(lib, file).await?.unwrap_or(0);
    match file_size(lib, dest_path).await? {
        Some(existing_size) if existing_size == size => {
            tracing::info!(path = %dest_path, "File sizes match, creating DB record");
            create_media_file_record(lib, ctx, dest_path, size, episode, library_path).await
        }
        Some(_) | None => {
            place_conflicting_file(lib, ctx, file, dest_path, episode, library_path, args).await
        }
    }
}

async fn place_conflicting_file(
    lib: &Library,
    ctx: &super::ImportContext,
    file: &SourceFile,
    dest_path: &str,
    episode: Option<&episodes::Model>,
    library_path: &crate::hooks::LibraryPathData,
    args: &ImportArgs,
) -> Result<media_files::Model, ImportError> {
    let size = source_size(lib, file).await?.unwrap_or(0);
    match resolve_conflict_path(lib, dest_path, size).await? {
        ConflictPath::Existing(path) => {
            tracing::info!(path = %path, "Reusing conflict copy placed by an earlier attempt");
            if let Some(existing) = find_media_file_by_path(lib, library_path, &path).await? {
                return Ok(media_files::Model {
                    size: Some(size),
                    ..existing
                });
            }
            create_media_file_record(lib, ctx, &path, size, episode, library_path).await
        }
        ConflictPath::New(path) => {
            tracing::info!(dest = %dest_path, new_path = %path, "File conflict, using unique name");
            copy_or_move_file(lib, &file.path, &path, args, Some(size), &library_path.path).await?;
            create_media_file_record(lib, ctx, &path, size, episode, library_path).await
        }
    }
}

enum ConflictPath {
    Existing(String),
    New(String),
}

async fn resolve_conflict_path(
    lib: &Library,
    dest_path: &str,
    size: i64,
) -> Result<ConflictPath, ImportError> {
    let path = Path::new(dest_path);
    let dir = path
        .parent()
        .map_or_else(String::new, |p| p.to_string_lossy().into_owned());
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(dest_path);
    let (base, ext) = match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => {
            let suffix = format!(".{ext}");
            let base = file_name
                .strip_suffix(&suffix)
                .unwrap_or(file_name)
                .to_owned();
            (base, suffix)
        }
        None => (file_name.to_owned(), String::new()),
    };
    for n in 1..=MAX_CONFLICT_SUFFIXES {
        let candidate = join_storage(&dir, &format!("{base}.{n}{ext}"));
        if !destination_exists(lib, &candidate).await? {
            return Ok(ConflictPath::New(candidate));
        }
        match file_size(lib, &candidate).await? {
            Some(candidate_size) if candidate_size == size => {
                return Ok(ConflictPath::Existing(candidate));
            }
            Some(_) | None => {}
        }
    }
    Err(ImportError::TooManyConflicts(dest_path.to_owned()))
}

async fn episode_lookup(
    lib: &Library,
    show_id: Uuid,
    season: i32,
    number: i32,
) -> Result<Option<episodes::Model>, ImportError> {
    episodes::Entity::find()
        .filter(episodes::Column::MediaItemId.eq(DbUuid(show_id)))
        .filter(episodes::Column::SeasonNumber.eq(season))
        .filter(episodes::Column::EpisodeNumber.eq(number))
        .one(lib.db.conn())
        .await
        .map_err(|_| ImportError::DatabaseError)
}

pub(crate) async fn refresh_episodes_once(lib: &Library, show: &media_items::Model) {
    let Some(lookup) = &lib.metadata else {
        tracing::warn!("Episode lookup unavailable; cannot refresh episodes");
        return;
    };
    let provider = resolve_refresh_provider(show);
    let Some((provider_type, provider_id)) = provider else {
        tracing::warn!(
            show = %show.title,
            "Could not resolve a metadata provider to refresh episodes"
        );
        return;
    };
    match lookup
        .fetch_by_ref(
            provider_type,
            provider_id,
            "tv_show",
            true,
            show.season_order.as_deref(),
        )
        .await
    {
        Ok(meta) => match lib.upsert_episodes(show.id.0, &meta.episodes).await {
            Ok(count) => {
                tracing::info!(
                    show = %show.title,
                    created = count,
                    "Refreshed episodes for TV show"
                );
            }
            Err(error) => {
                tracing::error!(show = %show.title, %error, "Failed to store refreshed episodes");
            }
        },
        Err(error) => {
            tracing::error!(show = %show.title, %error, "Failed to refresh episodes");
        }
    }
}

fn resolve_refresh_provider(item: &media_items::Model) -> Option<(&'static str, i64)> {
    let source = item.metadata_source.as_deref();
    if source == Some("tmdb")
        && let Some(id) = item.tmdb_id
    {
        return Some(("tmdb", i64::from(id)));
    }
    if source == Some("tvdb")
        && let Some(id) = item.tvdb_id
    {
        return Some(("tvdb", i64::from(id)));
    }
    if let Some(id) = item.tvdb_id {
        return Some(("tvdb", i64::from(id)));
    }
    if let Some(id) = item.tmdb_id {
        return Some(("tmdb", i64::from(id)));
    }
    let metadata: Value = item
        .metadata
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok())?;
    let id = metadata.get("id").and_then(Value::as_i64).or_else(|| {
        metadata
            .get("provider_id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<i64>().ok())
    })?;
    let provider = match source {
        Some("tvdb") => "tvdb",
        Some("tmdb") => "tmdb",
        _ => match metadata.get("provider").and_then(Value::as_str) {
            Some("tvdb") => "tvdb",
            _ => "tmdb",
        },
    };
    Some((provider, id))
}

fn topic_map(metadata: Option<&Value>) -> Map<String, Value> {
    metadata
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn upgrade_download(ctx: &super::ImportContext) -> bool {
    ctx.download
        .metadata
        .as_ref()
        .and_then(|v| v.get("upgrade_target_media_file_id"))
        .and_then(Value::as_str)
        .is_some()
}

/// `Records.supersede_target/3`: what a newly imported file supersedes.
/// Episodes resolve their own current best file and deliberately never fall
/// back to the download's single target id (a season pack shares one target
/// across many episodes); movies fall back to the target the sweep picked.
async fn supersede_target(
    lib: &Library,
    ctx: &super::ImportContext,
    media_item_id: Option<Uuid>,
    episode_id: Option<Uuid>,
) -> Result<Option<Uuid>, ImportError> {
    let Some(target_id) = ctx
        .download
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.get("upgrade_target_media_file_id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return Ok(None);
    };
    if episode_id.is_some() {
        return lib
            .current_best_file_id(None, episode_id)
            .await
            .map_err(ImportError::from_library);
    }
    match lib
        .current_best_file_id(media_item_id, None)
        .await
        .map_err(ImportError::from_library)?
    {
        Some(id) => Ok(Some(id)),
        None => Ok(Uuid::parse_str(&target_id).ok()),
    }
}

/// The files the library has of an episode, by their primary episode or a
/// link of a file that covers several.
async fn episode_files(
    lib: &Library,
    episode_id: Uuid,
) -> Result<Vec<media_files::Model>, ImportError> {
    let linked = Query::select()
        .column(media_file_episodes::Column::MediaFileId)
        .from(media_file_episodes::Entity)
        .and_where(media_file_episodes::Column::EpisodeId.eq(DbUuid(episode_id)))
        .to_owned();
    media_files::Entity::find()
        .filter(
            Condition::any()
                .add(media_files::Column::EpisodeId.eq(DbUuid(episode_id)))
                .add(media_files::Column::Id.in_subquery(linked)),
        )
        .filter(media_files::Column::TrashedAt.is_null())
        .filter(media_files::Column::ExtraKind.is_null())
        .all(lib.db.conn())
        .await
        .map_err(|_| ImportError::DatabaseError)
}

/// What a season pack does with a file whose every episode the library has:
/// `Skipped`, or `Imported` when an earlier attempt of this download placed
/// it, so that a retry counts it and removes its consumed source. `None`
/// when an episode still has no file. A row whose file is gone, which the
/// next scan trashes, is none: the pack may be the only copy left.
async fn owned_pack_file(
    lib: &Library,
    ctx: &super::ImportContext,
    file: &SourceFile,
    episode_ids: &[Uuid],
    library_path: &crate::hooks::LibraryPathData,
) -> Result<Option<FileOutcome>, ImportError> {
    let mut owned = Vec::new();
    for episode_id in episode_ids {
        let rows = episode_files(lib, *episode_id).await?;
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|row| Some(row.library_path_id?.0))
            .collect();
        let roots = lib.library_roots(&ids).await?;
        let mut present = false;
        for row in rows {
            let root = row.library_path_id.and_then(|id| {
                if id.0.to_string() == library_path.id {
                    Some(&library_path.path)
                } else {
                    roots.get(&id.0)
                }
            });
            let (Some(root), Some(relative)) = (root, row.relative_path.as_deref()) else {
                continue;
            };
            let path = join_storage(root, relative);
            if destination_exists(lib, &path).await? {
                present = true;
                owned.push((row, path));
            }
        }
        if !present {
            return Ok(None);
        }
    }
    let size = source_size(lib, file).await?;
    for (row, path) in owned {
        let in_library = row
            .library_path_id
            .is_some_and(|id| id.0.to_string() == library_path.id);
        if !in_library || !imported_from(&row, ctx.download.id) {
            continue;
        }
        let on_disk = file_size(lib, &path).await?;
        if size.is_some() && (size == on_disk || size == row.size) {
            // The earlier attempt may have failed between the row and its links.
            let now = UtcSeconds::new(lib.clock.now());
            add_episode_links(lib.db.conn(), row.id, episode_ids, now)
                .await
                .map_err(|_| ImportError::DatabaseError)?;
            return Ok(Some(FileOutcome::Imported(Box::new(media_files::Model {
                size: on_disk,
                ..row
            }))));
        }
    }
    Ok(Some(FileOutcome::Skipped))
}

/// Where a file goes and the episodes it covers, the first one its primary.
struct Target {
    episodes: Vec<episodes::Model>,
    /// The file names an episode the show does not have.
    unknown_episodes: bool,
    dest_dir: String,
}

enum TargetResolution {
    Resolved(Target),
    Unresolved(UnresolvedInfo),
}

fn unresolved_info(file: &SourceFile, season: Option<i32>, episode: Option<i32>) -> UnresolvedInfo {
    UnresolvedInfo {
        path: file.path.clone(),
        name: file.name.clone(),
        size: file.size,
        parsed_season: season,
        parsed_episode: episode,
    }
}

/// The episodes of `numbers` the show has, in that order.
async fn existing_episodes(
    lib: &Library,
    show_id: Uuid,
    season: i32,
    numbers: &[i32],
) -> Result<Vec<episodes::Model>, ImportError> {
    let mut found: Vec<episodes::Model> = Vec::new();
    for number in numbers {
        if let Some(episode) = episode_lookup(lib, show_id, season, *number).await?
            && !found.iter().any(|known| known.id == episode.id)
        {
            found.push(episode);
        }
    }
    Ok(found)
}

async fn season_dir(
    lib: &Library,
    show: &media_items::Model,
    library_path: &crate::hooks::LibraryPathData,
    episode: &episodes::Model,
) -> Result<String, ImportError> {
    let base = paths::series_base_path(lib, show, library_path, Some(episode)).await?;
    let season = episode.season_number;
    let name = match paths::season_folder_name(lib, show, library_path, &base, season).await {
        Ok(Some(name)) => name,
        _ => format!("Season {season:02}"),
    };
    Ok(join_storage(&base, &name))
}

fn is_season_pack(ctx: &super::ImportContext) -> bool {
    ctx.download
        .metadata
        .as_ref()
        .is_some_and(|metadata| metadata.get("season_pack") == Some(&Value::Bool(true)))
}

/// The season a pack was grabbed for, which its files need not name.
fn pack_season(ctx: &super::ImportContext) -> Option<i32> {
    let metadata = ctx.download.metadata.as_ref()?;
    if !is_season_pack(ctx) {
        return None;
    }
    i32::try_from(metadata.get("season_number")?.as_i64()?).ok()
}

async fn resolve_target(
    lib: &Library,
    ctx: &super::ImportContext,
    file: &SourceFile,
    library_path: &crate::hooks::LibraryPathData,
    refresh_attempted: &mut HashSet<Uuid>,
) -> Result<TargetResolution, ImportError> {
    let mut parsed = paths::parse_import_file(ctx, &file.name);
    let show = ctx.item.as_ref().filter(|item| item.r#type == "tv_show");
    let pack_season = pack_season(ctx);
    if let Some(show) = show {
        let first_episode = parsed.episodes.first().copied();
        if parsed.season.is_none() && first_episode.is_some() {
            parsed.season = match pack_season {
                Some(season) => Some(season),
                None => paths::show_only_season(lib, show.id.0).await?,
            };
        }
        let unresolved =
            || TargetResolution::Unresolved(unresolved_info(file, parsed.season, first_episode));
        if let Some(season) = parsed.season {
            if first_episode.is_none() {
                return Ok(unresolved());
            }
            let mut found = existing_episodes(lib, show.id.0, season, &parsed.episodes).await?;
            let wanted: HashSet<i32> = parsed.episodes.iter().copied().collect();
            if pack_season.is_some()
                && found.len() < wanted.len()
                && refresh_attempted.insert(show.id.0)
            {
                refresh_episodes_once(lib, show).await;
                found = existing_episodes(lib, show.id.0, season, &parsed.episodes).await?;
            }
            if let Some(primary) = found.first() {
                let dest_dir = season_dir(lib, show, library_path, primary).await?;
                return Ok(TargetResolution::Resolved(Target {
                    unknown_episodes: found.len() < wanted.len(),
                    episodes: found,
                    dest_dir,
                }));
            }
            if pack_season.is_some() {
                return Ok(unresolved());
            }
        }
        if ctx.episode.is_none() {
            tracing::warn!(
                download_id = %ctx.download.id,
                file = %file.name,
                season = ?parsed.season,
                episode = ?first_episode,
                "TV file resolved to no episode; leaving it unresolved"
            );
            return Ok(unresolved());
        }
    }
    Ok(TargetResolution::Resolved(Target {
        episodes: ctx.episode.clone().into_iter().collect(),
        unknown_episodes: false,
        dest_dir: paths::build_destination_path(lib, ctx, library_path).await?,
    }))
}

/// `FileImport.import_file/5`.
async fn import_file(
    lib: &Library,
    ctx: &super::ImportContext,
    file: &SourceFile,
    library_path: &crate::hooks::LibraryPathData,
    args: &ImportArgs,
    refresh_attempted: &mut HashSet<Uuid>,
) -> Result<FileImportResult, ImportError> {
    let target = match resolve_target(lib, ctx, file, library_path, refresh_attempted).await? {
        TargetResolution::Resolved(target) => target,
        TargetResolution::Unresolved(info) => return Ok(FileOutcome::Unresolved(info).into()),
    };
    let episode_ids: Vec<Uuid> = target.episodes.iter().map(|e| e.id.0).collect();
    // A file with an episode the show does not have yet may be the only copy
    // of it, so it is placed whatever the library has of the others.
    if is_season_pack(ctx)
        && !upgrade_download(ctx)
        && !target.unknown_episodes
        && !episode_ids.is_empty()
        && let Some(outcome) = owned_pack_file(lib, ctx, file, &episode_ids, library_path).await?
    {
        tracing::info!(
            download_id = %ctx.download.id,
            file = %file.name,
            episode_ids = ?episode_ids,
            "Skipping season pack file - its episodes already have a media file"
        );
        return Ok(FileImportResult {
            outcome,
            episode_ids,
        });
    }
    let media_file = place_and_link(lib, ctx, file, &target, library_path, args).await?;
    Ok(FileImportResult {
        outcome: FileOutcome::Imported(Box::new(media_file)),
        episode_ids,
    })
}

/// Places the file and links it to every episode it covers, a row that was
/// there already included.
async fn place_and_link(
    lib: &Library,
    ctx: &super::ImportContext,
    file: &SourceFile,
    target: &Target,
    library_path: &crate::hooks::LibraryPathData,
    args: &ImportArgs,
) -> Result<media_files::Model, ImportError> {
    let media_file = import_file_to_destination(
        lib,
        ctx,
        file,
        target.episodes.first(),
        &target.dest_dir,
        library_path,
        args,
    )
    .await?;
    let episode_ids: Vec<Uuid> = target.episodes.iter().map(|e| e.id.0).collect();
    let now = UtcSeconds::new(lib.clock.now());
    add_episode_links(lib.db.conn(), media_file.id, &episode_ids, now)
        .await
        .map_err(|_| ImportError::DatabaseError)?;
    Ok(media_file)
}

/// Stores the files left for the user to match. The import finishes as
/// partial on the strength of that list, so a failed write is an error, which
/// the retry gets over.
async fn flag_unresolved_files(
    lib: &Library,
    ctx: &super::ImportContext,
    unresolved: &[UnresolvedInfo],
) -> Result<(), ImportError> {
    let mut metadata = topic_map(ctx.download.metadata.as_ref());
    let data: Vec<Value> = unresolved
        .iter()
        .map(|info| {
            json!({
                "path": info.path,
                "name": info.name,
                "size": info.size,
                "parsed_season": info.parsed_season,
                "parsed_episode": info.parsed_episode,
                "assigned_episode_id": Value::Null,
            })
        })
        .collect();
    metadata.insert("unresolved_files".into(), Value::Array(data));
    let Some(importer) = &lib.download_importer else {
        return Ok(());
    };
    importer
        .set_unresolved_files(ctx.download.id, Value::Object(metadata))
        .await
        .map_err(|error| {
            tracing::warn!(download_id = %ctx.download.id, %error, "Failed to flag unresolved files");
            ImportError::DatabaseError
        })
}

pub(crate) fn placed_sources(
    paths: &[String],
    results: &[FileImportResult],
) -> Vec<(String, Option<i64>)> {
    paths
        .iter()
        .zip(results.iter())
        .filter_map(|(path, result)| match &result.outcome {
            FileOutcome::Imported(media_file) => Some((path.clone(), media_file.size)),
            _ => None,
        })
        .collect()
}

fn local_same_size(a: &str, b: &str) -> bool {
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    ma.len() == mb.len()
}

fn local_same_inode(a: &str, b: &str) -> bool {
    crate::fs_identity::same_file(Path::new(a), Path::new(b))
}

fn hardlink_blocker(source: &str, dest: &str) -> &'static str {
    let same = Path::new(dest)
        .parent()
        .is_some_and(|parent| crate::fs_identity::same_volume(Path::new(source), parent));
    if same {
        "link_refused"
    } else {
        "different_filesystems"
    }
}

pub(crate) fn placement_summary(
    paths: &[String],
    results: &[FileImportResult],
    library_path: &crate::hooks::LibraryPathData,
    args: &ImportArgs,
) -> Option<Value> {
    if !args.use_hardlinks {
        return None;
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    for (source, result) in paths.iter().zip(results.iter()) {
        let FileOutcome::Imported(media_file) = &result.outcome else {
            continue;
        };
        let Some(rel) = media_file.relative_path.as_deref() else {
            continue;
        };
        let dest = join_storage(&library_path.path, rel);
        if is_s3_path(source) || is_s3_path(&dest) {
            continue;
        }
        if local_same_size(source, &dest) {
            pairs.push((source.clone(), dest));
        }
    }
    if pairs.is_empty() {
        return None;
    }
    if let Some((source, dest)) = pairs
        .iter()
        .find(|(source, dest)| !local_same_inode(source, dest))
    {
        return Some(json!({
            "method": "copy",
            "reason": hardlink_blocker(source, dest),
        }));
    }
    Some(json!({"method": "hardlink"}))
}

async fn cleanup_source_file(path: &str, size: Option<i64>) {
    match tokio::fs::metadata(path).await {
        Ok(meta) => {
            if size != i64::try_from(meta.len()).ok() {
                tracing::warn!(path, "Kept consumed source: differs from library file");
                return;
            }
            if let Err(error) = tokio::fs::remove_file(path).await {
                tracing::warn!(path, %error, "Kept consumed source");
            } else {
                tracing::debug!(path, "Removed consumed import source");
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(path, %error, "Kept consumed source");
        }
    }
}

async fn remove_consumed_sources(
    _importer: &dyn DownloadImporter,
    sources: &[(String, Option<i64>)],
    args: &ImportArgs,
    _download_id: Uuid,
) {
    if !args.move_source {
        return;
    }
    for (path, size) in sources {
        cleanup_source_file(path, *size).await;
    }
}

fn list_job_files(dir: &str) -> Result<Vec<SourceFile>, String> {
    fn walk(dir: &Path, out: &mut Vec<SourceFile>) -> Result<(), String> {
        let entries = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
        for entry in entries.flatten() {
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_type().is_dir() {
                walk(&path, out)?;
            } else if meta.file_type().is_file() {
                out.push(SourceFile {
                    path: path.to_string_lossy().into_owned(),
                    name: entry.file_name().to_string_lossy().into_owned(),
                    size: i64::try_from(meta.len()).ok(),
                });
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(Path::new(dir), &mut out)?;
    Ok(out)
}

fn shared_download_root(save_path: &str, download_root: Option<&str>) -> bool {
    let Some(root) = download_root.filter(|r| !r.is_empty()) else {
        return false;
    };
    crate::maintenance::dirs::normalize(save_path) == crate::maintenance::dirs::normalize(root)
}

async fn remove_job_folder(
    lib: &Library,
    importer: &dyn DownloadImporter,
    sources: &[(String, Option<i64>)],
    args: &ImportArgs,
    ctx: &super::ImportContext,
    library_type: &str,
) {
    let Some(save_path) = args.save_path.as_deref().filter(|p| !p.is_empty()) else {
        return;
    };
    if !args.move_source
        || sources.is_empty()
        || !Path::new(save_path).is_absolute()
        || !ctx.download.job_folder_client
    {
        return;
    }
    let Ok(save_path) = importer.map_path(&ctx.download, save_path).await else {
        return;
    };
    let Some(save_path) =
        check_job_folder(lib, importer, &save_path, sources, ctx, library_type).await
    else {
        return;
    };
    if let Err(error) = tokio::fs::remove_dir_all(&save_path).await {
        tracing::warn!(
            path = save_path,
            %error,
            download_id = %ctx.download.id,
            "Kept job folder"
        );
    }
}

async fn check_job_folder(
    lib: &Library,
    importer: &dyn DownloadImporter,
    save_path: &str,
    sources: &[(String, Option<i64>)],
    ctx: &super::ImportContext,
    library_type: &str,
) -> Option<String> {
    if !tokio::fs::metadata(save_path)
        .await
        .is_ok_and(|m| m.is_dir())
    {
        return None;
    }
    if !sources
        .iter()
        .all(|(path, _)| crate::maintenance::dirs::inside(path, save_path))
    {
        return None;
    }
    let mapped_root = match ctx.download.download_directory.as_deref() {
        Some(root) => Some(importer.map_path(&ctx.download, root).await.ok()?),
        None => None,
    };
    if shared_download_root(save_path, mapped_root.as_deref()) {
        return None;
    }
    let paths = match &lib.paths {
        Some(paths) => paths.list().await.ok().unwrap_or_default(),
        None => Vec::new(),
    };
    if paths.iter().any(|lp| {
        let path = &lp.path;
        !is_s3_path(path)
            && (crate::maintenance::dirs::normalize(path)
                == crate::maintenance::dirs::normalize(save_path)
                || crate::maintenance::dirs::inside(path, save_path))
    }) {
        return None;
    }
    let Ok(mut rd) = tokio::fs::read_dir(save_path).await else {
        return None;
    };
    let mut entries = Vec::new();
    while let Ok(Some(entry)) = rd.next_entry().await {
        entries.push(entry);
    }
    for entry in &entries {
        let path = entry.path();
        if !tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_dir()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if JOB_FOLDER_CLUTTER_DIRS.contains(&name.as_str()) {
            continue;
        }
        let path_string = path.to_string_lossy().into_owned();
        if !sources
            .iter()
            .any(|(source, _)| crate::maintenance::dirs::inside(source, &path_string))
        {
            return None;
        }
    }
    let left = Listing {
        files: list_job_files(save_path).ok()?,
        root: save_path,
    };
    if !left.wanted(library_type).is_empty() {
        return None;
    }
    Some(save_path.to_owned())
}

pub(crate) async fn cleanup_sources(
    lib: &Library,
    importer: &dyn DownloadImporter,
    placed: &[(String, Option<i64>)],
    args: &ImportArgs,
    ctx: &super::ImportContext,
    library_type: &str,
    complete: bool,
) {
    remove_consumed_sources(importer, placed, args, ctx.download.id).await;
    if complete {
        remove_job_folder(lib, importer, placed, args, ctx, library_type).await;
    }
}

pub(crate) async fn organize_and_import_files(
    lib: &Library,
    ctx: &super::ImportContext,
    listing: &Listing<'_>,
    library_path: &crate::hooks::LibraryPathData,
    args: &ImportArgs,
) -> Result<OrganizeSuccess, ImportError> {
    let importable_files = listing.wanted(&library_path.r#type);
    if importable_files.is_empty() {
        tracing::warn!(
            download_id = %ctx.download.id,
            library_type = %library_path.r#type,
            "No importable files found in download"
        );
        return Err(ImportError::NoImportableFiles);
    }

    let mut refresh_attempted = HashSet::new();
    let mut results = Vec::with_capacity(importable_files.len());
    for file in &importable_files {
        results.push(
            import_file(lib, ctx, file, library_path, args, &mut refresh_attempted)
                .await
                .unwrap_or_else(|reason| FileOutcome::Error(reason).into()),
        );
    }

    let mut placed_any = false;
    let mut delivered_episodes = HashSet::new();
    let mut unresolved: Vec<UnresolvedInfo> = Vec::new();
    let mut errors: Vec<ImportError> = Vec::new();
    for result in &results {
        delivered_episodes.extend(result.episode_ids.iter().copied());
        match &result.outcome {
            FileOutcome::Imported(_) => placed_any = true,
            FileOutcome::Unresolved(info) => unresolved.push(info.clone()),
            FileOutcome::Skipped => {}
            FileOutcome::Error(reason) => errors.insert(0, reason.clone()),
        }
    }
    let paths: Vec<String> = importable_files.iter().map(|f| f.path.clone()).collect();

    // The unresolved files are flagged first, and stay flagged while a file
    // that failed is retried.
    if !unresolved.is_empty() {
        flag_unresolved_files(lib, ctx, &unresolved).await?;
    }
    if let Some(representative) = errors.into_iter().next() {
        return Err(if placed_any {
            ImportError::PartialImportReason(Box::new(representative))
        } else {
            representative
        });
    }
    if !unresolved.is_empty() && !placed_any {
        return Err(ImportError::AllFilesUnresolved);
    }
    // Nothing placed and nothing left over: the library already had an
    // episode file for each of them.
    Ok(OrganizeSuccess {
        delivered_episodes,
        placed_sources: placed_sources(&paths, &results),
        placement: placement_summary(&paths, &results, library_path, args),
        unresolved: !unresolved.is_empty(),
    })
}

/// `FileImport.detect_partial_pack/2`: fewer episodes than the pack promised.
/// `delivered` holds the episodes its files cover, so a double episode counts
/// twice and a file skipped because the library already had it still counts.
pub(crate) fn detect_partial_pack(
    ctx: &super::ImportContext,
    delivered: &HashSet<Uuid>,
) -> Option<&'static str> {
    let metadata = topic_map(ctx.download.metadata.as_ref());
    let expected_count = metadata.get("episode_count").and_then(Value::as_i64)?;
    let ids = |key: &str| -> HashSet<Uuid> {
        metadata
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|id| Uuid::parse_str(id.as_str()?).ok())
            .collect()
    };
    let skipped = ids("skipped_owned_episode_ids");
    let expected = expected_count - i64::try_from(skipped.len()).unwrap_or(0);
    if expected <= 0 {
        return None;
    }
    let mut episodes = delivered | &ids("early_imported_episode_ids");
    episodes.retain(|id| !skipped.contains(id));
    if i64::try_from(episodes.len()).unwrap_or(i64::MAX) < expected {
        tracing::warn!(
            download_id = %ctx.download.id,
            title = %ctx.download.title,
            expected_episode_count = expected,
            matched_episode_count = episodes.len(),
            "Season pack delivered fewer episodes than promised"
        );
        return Some("partial_pack");
    }
    None
}

/// `MediaImport.place_target/4` (used by early imports and hand-matched
/// targeted imports): places one source file for a known episode target.
pub(crate) async fn place_target(
    lib: &Library,
    ctx: &super::ImportContext,
    target: &super::TargetFile,
    library_path: &crate::hooks::LibraryPathData,
    args: &ImportArgs,
) -> Result<media_files::Model, ImportError> {
    let meta = tokio::fs::metadata(&target.path).await;
    let Ok(meta) = meta else {
        tracing::warn!(path = %target.path, download_id = %ctx.download.id, "Target file no longer exists");
        return Err(ImportError::FileNotFound);
    };
    let episode = match target.episode_id {
        Some(id) => episodes::Entity::find_by_id(DbUuid(id))
            .one(lib.db.conn())
            .await
            .map_err(|_| ImportError::DatabaseError)?,
        None => None,
    };
    let file = SourceFile {
        path: target.path.clone(),
        name: Path::new(&target.path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&target.path)
            .to_owned(),
        size: i64::try_from(meta.len()).ok(),
    };
    let dest_dir = match (episode.as_ref(), ctx.item.as_ref()) {
        (Some(episode), Some(item)) => season_dir(lib, item, library_path, episode).await?,
        _ => paths::build_destination_path(lib, ctx, library_path).await?,
    };
    let target = Target {
        episodes: match episode {
            Some(episode) => covered_episodes(lib, ctx, &file, episode).await?,
            None => Vec::new(),
        },
        unknown_episodes: false,
        dest_dir,
    };
    place_and_link(lib, ctx, &file, &target, library_path, args).await
}

/// `episode`, which the file was matched to, and the other episodes its name
/// gives. A name that does not include `episode` was overruled by the match,
/// so it adds nothing.
async fn covered_episodes(
    lib: &Library,
    ctx: &super::ImportContext,
    file: &SourceFile,
    episode: episodes::Model,
) -> Result<Vec<episodes::Model>, ImportError> {
    let parsed = paths::parse_import_file(ctx, &file.name);
    let (show_id, season) = (episode.media_item_id.0, episode.season_number);
    let matched = episode.id;
    let named = parsed.season.is_none_or(|parsed| parsed == season)
        && parsed.episodes.contains(&episode.episode_number);
    let mut covered = vec![episode];
    if named {
        let others = existing_episodes(lib, show_id, season, &parsed.episodes).await?;
        covered.extend(others.into_iter().filter(|other| other.id != matched));
    }
    Ok(covered)
}

#[cfg(test)]
mod tests {
    use super::ensure_destination_dir;

    #[test]
    fn no_directory_is_created_outside_the_library() {
        let temp = tempfile::tempdir().unwrap();
        let root = mydia_core::paths::to_stored(&temp.path().join("library"));
        assert!(ensure_destination_dir(&format!("{root}/../outside/Film"), &root).is_err());
        assert!(!temp.path().join("outside").exists());
        ensure_destination_dir(&format!("{root}/Movies/Film"), &root).unwrap();
        assert!(temp.path().join("library/Movies/Film").is_dir());
    }
}

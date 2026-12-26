//! `Mydia.Jobs.MediaImport.Discovery`, `FileImport`, `Placement` and
//! `Records`: filtering downloaded files, resolving their episode targets,
//! organizing them into the library, creating `media_files` rows, conflict
//! handling, placement metadata and source cleanup.

use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

use chrono::SecondsFormat;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::activity::{ActivityRecord, Severity};
use regex::Regex;
use sea_orm::{ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::ImportArgs;
use super::content_probe;
use super::failure::ImportError;
use super::paths;
use crate::entities::{episodes, media_file_episodes, media_files, media_items};
use crate::hooks::{DownloadImporter, DownloadSourceFile};
use crate::maintenance::dirs::join_storage;
use crate::maintenance::namer::{self, QualityInfo};
use crate::maintenance::organizer::{self, FallbackMode, PlaceOpts};
use crate::storage::is_s3_path;
use crate::{Library, LibraryError};

/// Video extensions an import accepts (`ImportCandidates.@video_extensions`).
pub(crate) const IMPORTABLE_EXTENSIONS: &[&str] = &[
    ".mkv", ".mp4", ".avi", ".mov", ".wmv", ".flv", ".webm", ".m4v", ".mpg", ".mpeg", ".m2ts",
];

/// Extensions whose sample detection is skipped (`SampleDetector.skip_detection?/1`).
const SKIP_DETECTION_EXTENSIONS: &[&str] = &[".flv", ".strm", ".iso", ".img", ".m2ts"];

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
}

#[derive(Debug, Clone)]
pub(crate) struct OrganizeSuccess {
    pub imported_files: Vec<media_files::Model>,
    pub placed_sources: Vec<(String, Option<i64>)>,
    pub placement: Option<Value>,
}

fn ext_lower(path: &str) -> String {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_lowercase()))
        .unwrap_or_default()
}

pub(crate) fn importable(file: &SourceFile, library_type: &str) -> bool {
    match library_type {
        "movies" | "series" | "mixed" => {
            IMPORTABLE_EXTENSIONS.contains(&ext_lower(&file.name).as_str())
        }
        _ => true,
    }
}

pub(crate) fn skip_detection(path: &str) -> bool {
    SKIP_DETECTION_EXTENSIONS.contains(&ext_lower(path).as_str())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Detection {
    None,
    Sample {
        folder: Option<String>,
        by_filename: bool,
    },
    Trailer {
        folder: Option<String>,
        by_filename: bool,
    },
    Extra {
        folder: Option<String>,
        by_filename: bool,
    },
}

impl Detection {
    pub(crate) fn excluded(&self) -> bool {
        !matches!(self, Self::None)
    }

    fn reason(&self) -> Option<String> {
        match self {
            Self::None => None,
            Self::Sample {
                folder,
                by_filename,
            } => Some(match folder {
                Some(name) => format!("Sample file (in {name} folder)"),
                None if *by_filename => "Sample file (detected from filename)".into(),
                None => "Sample file".into(),
            }),
            Self::Trailer {
                folder,
                by_filename,
            } => Some(match folder {
                Some(name) => format!("Trailer (in {name} folder)"),
                None if *by_filename => "Trailer (detected from filename)".into(),
                None => "Trailer".into(),
            }),
            Self::Extra {
                folder,
                by_filename,
            } => Some(match folder {
                Some(name) => format!("Extra content (in {name} folder)"),
                None if *by_filename => "Extra content (detected from filename)".into(),
                None => "Extra content".into(),
            }),
        }
    }
}

const SAMPLE_FOLDERS: &[&str] = &["sample", "samples"];
const TRAILER_FOLDERS: &[&str] = &["trailers", "trailer"];
const EXTRAS_FOLDERS: &[&str] = &[
    "behind the scenes",
    "deleted scenes",
    "featurettes",
    "interviews",
    "scenes",
    "shorts",
    "other",
    "extras",
];

fn detect_folder(path: &str) -> Option<Detection> {
    for component in path.split('/') {
        let lower = component.to_lowercase();
        if SAMPLE_FOLDERS.contains(&lower.as_str()) {
            return Some(Detection::Sample {
                folder: Some(component.to_owned()),
                by_filename: false,
            });
        }
        if TRAILER_FOLDERS.contains(&lower.as_str()) {
            return Some(Detection::Trailer {
                folder: Some(component.to_owned()),
                by_filename: false,
            });
        }
        if EXTRAS_FOLDERS.contains(&lower.as_str()) {
            return Some(Detection::Extra {
                folder: Some(component.to_owned()),
                by_filename: false,
            });
        }
    }
    None
}

fn detect_filename(path: &str) -> Detection {
    #[expect(clippy::expect_used, reason = "static regex is valid")]
    static SAMPLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[.\-_\s]sample(?:\s*\d+)?$").expect("sample pattern"));
    #[expect(clippy::expect_used, reason = "static regex is valid")]
    static TRAILER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[.\-_\s]trailer(?:\s*\d+)?$").expect("trailer pattern"));
    #[expect(clippy::expect_used, reason = "static regex is valid")]
    static EXTRA: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"[.\-_\s](?:featurette(?:\s*\d+)?|deleted(?:\s+scenes?)?|behind\s*the\s*scenes?|interview(?:s)?|(?:bonus|extra)(?:\s*\d+)?|short(?:s)?|other|scene(?:s)?(?:\s*\d+)?)$",
        )
        .expect("extra pattern")
    });
    let filename = Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(path);
    if SAMPLE.is_match(filename) {
        return Detection::Sample {
            folder: None,
            by_filename: true,
        };
    }
    if TRAILER.is_match(filename) {
        return Detection::Trailer {
            folder: None,
            by_filename: true,
        };
    }
    if EXTRA.is_match(filename) {
        return Detection::Extra {
            folder: None,
            by_filename: true,
        };
    }
    Detection::None
}

pub(crate) fn detect(path: &str) -> Detection {
    detect_folder(path).unwrap_or_else(|| detect_filename(path))
}

/// `ImportRun.sample_or_extra?/1`: a path `SampleDetector.skip_detection?/1`
/// does not skip whose detection marks it as a sample, trailer or extra.
pub(crate) fn sample_or_extra(path: &str) -> bool {
    !skip_detection(path) && detect(path).excluded()
}

fn filter_extras_and_samples(files: &[SourceFile]) -> Vec<SourceFile> {
    files
        .iter()
        .filter(|file| {
            if skip_detection(&file.path) {
                return true;
            }
            let detection = detect(&file.path);
            if detection.excluded() {
                tracing::info!(
                    path = %file.path,
                    reason = detection.reason().unwrap_or_default(),
                    "Skipping extra/sample/trailer file during import"
                );
                false
            } else {
                true
            }
        })
        .cloned()
        .collect()
}

/// `ImportCandidates.build/3`. The failure-time snapshot path has no download
/// target context in scope, so names parse untargeted, matching Elixir's
/// fallback when a download has no bound media item.
/// One candidate row and whether its content is worth probing.
fn candidate(file: &SourceFile, library_type: &str) -> (Value, bool) {
    let parsed = mydia_release_parser::parse(&file.name);
    let skip_reason = if !importable(file, library_type) {
        Some("not_video_extension".to_owned())
    } else if skip_detection(&file.path) {
        None
    } else {
        detect(&file.path).reason()
    };
    // Elixir compares `candidate["size"] >= @probe_size_floor`, where a
    // nil size (an atom) sorts above numbers: an unknown size is probed.
    let probe = skip_reason.as_deref() == Some("not_video_extension")
        && file
            .size
            .is_none_or(|size| size >= content_probe::PROBE_SIZE_FLOOR);
    let row = json!({
        "path": file.path,
        "name": file.name,
        "size": file.size,
        "skip_reason": skip_reason,
        "parsed_season": parsed.season,
        "parsed_episode": parsed.primary_episode().or_else(|| {
            mydia_release_parser::series_pack::leading_episode(&file.name)
        }),
    });
    (row, probe)
}

/// The candidate rows of a fresh folder listing, without `ffprobe` verdicts
/// (`ImportCandidates.build_candidates/3`): the caller keeps the ones the
/// failed import recorded.
#[must_use]
pub fn list_import_candidates(files: Vec<DownloadSourceFile>, library_type: &str) -> Vec<Value> {
    files
        .into_iter()
        .map(|file| candidate(&SourceFile::from_hook(file), library_type).0)
        .collect()
}

pub(crate) async fn build_candidates(files: &[SourceFile], library_type: &str) -> Value {
    let candidates: Vec<(String, bool, Value)> = files
        .iter()
        .map(|file| {
            let (row, probe) = candidate(file, library_type);
            (file.path.clone(), probe, row)
        })
        .collect();
    let probed: HashSet<String> = candidates
        .iter()
        .filter(|(_, probe, _)| *probe)
        .take(content_probe::PROBE_CAP)
        .map(|(path, _, _)| path.clone())
        .collect();
    let mut out = Vec::with_capacity(candidates.len());
    for (path, _probe, mut candidate) in candidates {
        if probed.contains(&path) {
            candidate["probe"] = content_probe::probe(&path).await;
        }
        out.push(candidate);
    }
    Value::Array(out)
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

fn ensure_destination_dir(dir: &str) -> Result<(), ImportError> {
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
) -> Result<(), ImportError> {
    let opts = PlaceOpts {
        use_hardlinks: args.use_hardlinks,
        fallback: FallbackMode::Copy,
        remove_source_after_hardlink: false,
        confine_to: None,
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

async fn ensure_episode_link(
    lib: &Library,
    file_id: DbUuid,
    episode_id: DbUuid,
    now: UtcSeconds,
) -> Result<(), ImportError> {
    let model = media_file_episodes::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        media_file_id: Set(file_id),
        episode_id: Set(episode_id),
        inserted_at: Set(now),
        updated_at: Set(now),
    };
    media_file_episodes::Entity::insert(model)
        .on_conflict_do_nothing_on([
            media_file_episodes::Column::MediaFileId,
            media_file_episodes::Column::EpisodeId,
        ])
        .exec(lib.db.conn())
        .await
        .map_err(|_| ImportError::DatabaseError)?;
    Ok(())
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

/// What `media_files.library_path_id` holds for `library_path`.
fn library_row_id(library_path: &crate::hooks::LibraryPathData) -> DbUuid {
    DbUuid(Uuid::parse_str(&library_path.id).unwrap_or_else(|_| Uuid::nil()))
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
        library_path_id: Set(Some(library_row_id(library_path))),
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
        ensure_episode_link(lib, saved.id, episode_id, now).await?;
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
    ensure_destination_dir(dest_dir)?;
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
                    tracing::info!(path = %dest_path, "Reusing existing media file");
                    Ok(existing)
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
    let size = file.size.or(file_size(lib, &file.path).await?).unwrap_or(0);
    copy_or_move_file(lib, &file.path, dest_path, args, Some(size)).await?;
    create_media_file_record(lib, ctx, dest_path, size, episode, library_path).await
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
    let size = file.size.or(file_size(lib, &file.path).await?).unwrap_or(0);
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
            Ok(existing.clone())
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
    let size = file.size.or(file_size(lib, &file.path).await?).unwrap_or(0);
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
    let size = file.size.or(file_size(lib, &file.path).await?).unwrap_or(0);
    match resolve_conflict_path(lib, dest_path, size).await? {
        ConflictPath::Existing(path) => {
            tracing::info!(path = %path, "Reusing conflict copy placed by an earlier attempt");
            create_media_file_record(lib, ctx, &path, size, episode, library_path).await
        }
        ConflictPath::New(path) => {
            tracing::info!(dest = %dest_path, new_path = %path, "File conflict, using unique name");
            copy_or_move_file(lib, &file.path, &path, args, Some(size)).await?;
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

async fn episode_media_files(lib: &Library, episode_id: Uuid) -> Vec<media_files::Model> {
    media_files::Entity::find()
        .filter(media_files::Column::EpisodeId.eq(DbUuid(episode_id)))
        .filter(media_files::Column::TrashedAt.is_null())
        .filter(media_files::Column::ExtraKind.is_null())
        .all(lib.db.conn())
        .await
        .unwrap_or_default()
}

/// Whether `media_file` is what an earlier attempt of this import made of
/// `file`.
fn placed_before(media_file: &media_files::Model, file: &SourceFile, download_id: Uuid) -> bool {
    let provenance = media_file
        .metadata
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
    provenance.is_some_and(|metadata| metadata["imported_from_download_id"] == json!(download_id))
        && file.size.is_none_or(|size| media_file.size == Some(size))
}

/// Takes `placed`, the row an earlier attempt of this import made of a file, as
/// this attempt's result. The source may be deleted next, so the placed file
/// has to be in this library in full; otherwise the attempt fails and the
/// source stays.
async fn reuse_placed_file(
    lib: &Library,
    placed: media_files::Model,
    library_path: &crate::hooks::LibraryPathData,
) -> FileOutcome {
    let path = join_storage(
        &library_path.path,
        placed.relative_path.as_deref().unwrap_or_default(),
    );
    // The title may have moved to another library since, where the same path
    // would be another file.
    let same_library = placed.library_path_id == Some(library_row_id(library_path));
    let on_disk = if same_library {
        match destination_exists(lib, &path).await {
            Ok(true) => file_size(lib, &path).await,
            Ok(false) => Ok(None),
            Err(error) => Err(error),
        }
    } else {
        Ok(None)
    };
    match on_disk {
        Ok(Some(size)) if placed.size == Some(size) => FileOutcome::Imported(Box::new(placed)),
        Ok(_) => FileOutcome::Error(ImportError::Storage(format!(
            "the file placed by an earlier attempt is missing or incomplete: {path}"
        ))),
        Err(error) => FileOutcome::Error(error),
    }
}

enum TargetResolution {
    Resolved {
        episode: Option<episodes::Model>,
        dest_dir: String,
    },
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

#[expect(
    clippy::too_many_lines,
    clippy::expect_used,
    reason = "mirrors FileImport.import_file/5 inputs; item is checked above"
)]
async fn import_file(
    lib: &Library,
    ctx: &super::ImportContext,
    file: &SourceFile,
    library_path: &crate::hooks::LibraryPathData,
    args: &ImportArgs,
    refresh_attempted: &mut HashSet<Uuid>,
) -> FileImportResult {
    let mut parsed = paths::parse_import_file(ctx, &file.name);
    let metadata = topic_map(ctx.download.metadata.as_ref());
    let is_season_pack = metadata.get("season_pack").and_then(Value::as_bool) == Some(true);
    let season_pack_season = metadata
        .get("season_number")
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok());
    let is_tv_show = ctx
        .item
        .as_ref()
        .is_some_and(|item| item.r#type == "tv_show");

    if parsed.season.is_none()
        && !parsed.episodes.is_empty()
        && season_pack_season.is_none()
        && let Some(show) = ctx.item.as_ref().filter(|_| is_tv_show)
    {
        parsed.season = match paths::show_only_season(lib, show.id.0).await {
            Ok(season) => season,
            Err(error) => {
                return FileImportResult {
                    outcome: FileOutcome::Error(ImportError::from_library(error)),
                };
            }
        };
    }

    let resolution = if is_tv_show
        && is_season_pack
        && season_pack_season.is_some()
        && !parsed.episodes.is_empty()
    {
        let item = ctx.item.as_ref().expect("is_tv_show checked");
        let episode_number = parsed.episodes[0];
        let file_season = parsed.season.or(season_pack_season).unwrap_or(1);
        let mut episode = episode_lookup(lib, item.id.0, file_season, episode_number)
            .await
            .unwrap_or(None);
        if episode.is_none() && refresh_attempted.insert(item.id.0) {
            refresh_episodes_once(lib, item).await;
            episode = episode_lookup(lib, item.id.0, file_season, episode_number)
                .await
                .unwrap_or(None);
        }
        match episode {
            Some(episode) => {
                match paths::series_base_path(lib, item, library_path, Some(&episode)).await {
                    Ok(base) => {
                        let season_name = match paths::season_folder_name(
                            lib,
                            item,
                            library_path,
                            &base,
                            file_season,
                        )
                        .await
                        {
                            Ok(Some(name)) => name,
                            _ => format!("Season {file_season:02}"),
                        };
                        let dest_dir = join_storage(&base, &season_name);
                        TargetResolution::Resolved {
                            episode: Some(episode),
                            dest_dir,
                        }
                    }
                    Err(error) => {
                        return FileImportResult {
                            outcome: FileOutcome::Error(ImportError::from_library(error)),
                        };
                    }
                }
            }
            None => TargetResolution::Unresolved(unresolved_info(
                file,
                Some(file_season),
                Some(episode_number),
            )),
        }
    } else if is_tv_show && parsed.season.is_some() && !parsed.episodes.is_empty() {
        let item = ctx.item.as_ref().expect("is_tv_show checked");
        let episode_number = parsed.episodes[0];
        let season = parsed.season.unwrap_or(1);
        let episode = episode_lookup(lib, item.id.0, season, episode_number)
            .await
            .unwrap_or(None);
        if let Some(episode) = episode {
            match paths::series_base_path(lib, item, library_path, Some(&episode)).await {
                Ok(base) => {
                    let season_name =
                        match paths::season_folder_name(lib, item, library_path, &base, season)
                            .await
                        {
                            Ok(Some(name)) => name,
                            _ => format!("Season {season:02}"),
                        };
                    let dest_dir = join_storage(&base, &season_name);
                    TargetResolution::Resolved {
                        episode: Some(episode),
                        dest_dir,
                    }
                }
                Err(error) => {
                    return FileImportResult {
                        outcome: FileOutcome::Error(ImportError::from_library(error)),
                    };
                }
            }
        } else {
            let dest_dir = match paths::build_destination_path(lib, ctx, library_path).await {
                Ok(dest_dir) => dest_dir,
                Err(error) => {
                    return FileImportResult {
                        outcome: FileOutcome::Error(ImportError::from_library(error)),
                    };
                }
            };
            TargetResolution::Resolved {
                episode: ctx.episode.clone(),
                dest_dir,
            }
        }
    } else if is_tv_show && parsed.season.is_some() && parsed.episodes.is_empty() {
        TargetResolution::Unresolved(unresolved_info(file, parsed.season, None))
    } else if is_tv_show && let Some(episode) = ctx.episode.clone() {
        match paths::build_destination_path(lib, ctx, library_path).await {
            Ok(dest_dir) => TargetResolution::Resolved {
                episode: Some(episode),
                dest_dir,
            },
            Err(error) => {
                return FileImportResult {
                    outcome: FileOutcome::Error(ImportError::from_library(error)),
                };
            }
        }
    } else {
        match paths::build_destination_path(lib, ctx, library_path).await {
            Ok(dest_dir) => TargetResolution::Resolved {
                episode: ctx.episode.clone(),
                dest_dir,
            },
            Err(error) => {
                return FileImportResult {
                    outcome: FileOutcome::Error(ImportError::from_library(error)),
                };
            }
        }
    };

    let (episode, dest_dir) = match resolution {
        TargetResolution::Unresolved(info) => {
            return FileImportResult {
                outcome: FileOutcome::Unresolved(info),
            };
        }
        TargetResolution::Resolved {
            episode, dest_dir, ..
        } => (episode, dest_dir),
    };

    if is_tv_show && episode.is_none() {
        tracing::warn!(
            download_id = %ctx.download.id,
            file = %file.name,
            season = ?parsed.season,
            episode = ?parsed.episodes.first(),
            "TV file resolved to no episode; leaving it unresolved"
        );
        return FileImportResult {
            outcome: FileOutcome::Unresolved(unresolved_info(
                file,
                parsed.season,
                parsed.episodes.first().copied(),
            )),
        };
    }

    if is_season_pack
        && !upgrade_download(ctx)
        && let Some(episode) = episode.as_ref()
        && let owned = episode_media_files(lib, episode.id.0).await
        && !owned.is_empty()
    {
        if let Some(own) = owned
            .into_iter()
            .find(|owned| placed_before(owned, file, ctx.download.id))
        {
            return FileImportResult {
                outcome: reuse_placed_file(lib, own, library_path).await,
            };
        }
        tracing::info!(
            download_id = %ctx.download.id,
            file = %file.name,
            episode_id = %episode.id.0,
            "Skipping season pack file - episode already has a media file"
        );
        return FileImportResult {
            outcome: FileOutcome::Skipped,
        };
    }

    match import_file_to_destination(
        lib,
        ctx,
        file,
        episode.as_ref(),
        &dest_dir,
        library_path,
        args,
    )
    .await
    {
        Ok(media_file) => FileImportResult {
            outcome: FileOutcome::Imported(Box::new(media_file)),
        },
        Err(reason) => FileImportResult {
            outcome: FileOutcome::Error(reason),
        },
    }
}

async fn flag_unresolved_files(
    lib: &Library,
    ctx: &super::ImportContext,
    unresolved: &[UnresolvedInfo],
) {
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
        return;
    };
    if let Err(error) = importer
        .set_unresolved_files(ctx.download.id, Value::Object(metadata))
        .await
    {
        tracing::warn!(download_id = %ctx.download.id, %error, "Failed to flag unresolved files");
    }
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
            if size.is_some_and(|s| s != i64::try_from(meta.len()).unwrap_or(i64::MAX)) {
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
    let Ok(save_path) = importer.map_path(save_path).await else {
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
        Some(root) => Some(importer.map_path(root).await.ok()?),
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
    let files = list_job_files(save_path).ok()?;
    let left: Vec<SourceFile> = filter_extras_and_samples(
        &files
            .into_iter()
            .filter(|file| importable(file, library_type))
            .collect::<Vec<_>>(),
    );
    if !left.is_empty() {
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
    files: &[SourceFile],
    library_path: &crate::hooks::LibraryPathData,
    args: &ImportArgs,
) -> Result<OrganizeSuccess, ImportError> {
    let by_type: Vec<SourceFile> = files
        .iter()
        .filter(|file| importable(file, &library_path.r#type))
        .cloned()
        .collect();
    let importable_files = filter_extras_and_samples(&by_type);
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
        results.push(import_file(lib, ctx, file, library_path, args, &mut refresh_attempted).await);
    }

    let mut imported_files: Vec<media_files::Model> = Vec::new();
    let mut unresolved: Vec<UnresolvedInfo> = Vec::new();
    let mut errors: Vec<ImportError> = Vec::new();
    for result in &results {
        match &result.outcome {
            FileOutcome::Imported(model) => imported_files.push((**model).clone()),
            FileOutcome::Unresolved(info) => unresolved.push(info.clone()),
            FileOutcome::Skipped => {}
            FileOutcome::Error(reason) => errors.insert(0, reason.clone()),
        }
    }
    let paths: Vec<String> = importable_files.iter().map(|f| f.path.clone()).collect();
    let placed = placed_sources(&paths, &results);
    let placement = placement_summary(&paths, &results, library_path, args);

    if !unresolved.is_empty() && imported_files.is_empty() {
        flag_unresolved_files(lib, ctx, &unresolved).await;
        return Err(ImportError::AllFilesUnresolved);
    }
    if !unresolved.is_empty() {
        flag_unresolved_files(lib, ctx, &unresolved).await;
        return Ok(OrganizeSuccess {
            imported_files,
            placed_sources: placed,
            placement,
        });
    }
    if imported_files.is_empty() {
        return Err(errors
            .into_iter()
            .next()
            .unwrap_or(ImportError::PartialImport));
    }
    if !errors.is_empty() {
        let representative = errors
            .into_iter()
            .next()
            .unwrap_or(ImportError::PartialImport);
        return Err(ImportError::PartialImportReason(Box::new(representative)));
    }
    Ok(OrganizeSuccess {
        imported_files,
        placed_sources: placed,
        placement,
    })
}

/// `FileImport.detect_partial_pack/2`.
pub(crate) fn detect_partial_pack(
    ctx: &super::ImportContext,
    imported_models: &[media_files::Model],
) -> Option<&'static str> {
    let metadata = topic_map(ctx.download.metadata.as_ref());
    let expected_count = metadata.get("episode_count").and_then(Value::as_i64)?;
    let skipped_count = metadata
        .get("skipped_owned_episode_ids")
        .and_then(Value::as_array)
        .map_or(0, |a| i64::try_from(a.len()).unwrap_or(0));
    let expected = expected_count - skipped_count;
    if expected <= 0 {
        return None;
    }
    let mut episodes: HashSet<Uuid> = imported_models
        .iter()
        .filter_map(|model| model.episode_id.map(|u| u.0))
        .collect();
    if let Some(early) = metadata
        .get("early_imported_episode_ids")
        .and_then(Value::as_array)
    {
        for id in early {
            if let Some(parsed) = id.as_str().and_then(|s| Uuid::parse_str(s).ok()) {
                episodes.insert(parsed);
            }
        }
    }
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
    let dest_dir = if let (Some(episode), Some(item)) = (episode.as_ref(), ctx.item.as_ref()) {
        let base = paths::series_base_path(lib, item, library_path, Some(episode)).await?;
        let season_name =
            paths::season_folder_name(lib, item, library_path, &base, episode.season_number)
                .await?
                .unwrap_or_else(|| format!("Season {:02}", episode.season_number));
        join_storage(&base, &season_name)
    } else {
        paths::build_destination_path(lib, ctx, library_path).await?
    };
    import_file_to_destination(
        lib,
        ctx,
        &file,
        episode.as_ref(),
        &dest_dir,
        library_path,
        args,
    )
    .await
}

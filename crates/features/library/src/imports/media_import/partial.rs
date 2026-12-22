//! `Mydia.Jobs.MediaImport.Partial`: early import of finished files of a
//! still-running download.

use serde_json::{Map, Value};

use super::ImportArgs;
use super::ImportContext;
use super::TargetFile;
use super::failure::ImportError;
use super::placement;
use crate::Library;
use crate::hooks::DownloadImporter;

pub(crate) enum PartialRun {
    Ok,
    Partial,
    Cancel(ImportError),
}

fn topic_map(metadata: Option<&Value>) -> Map<String, Value> {
    metadata
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn append_uniq(metadata: &mut Map<String, Value>, key: &str, values: Vec<Value>) {
    if values.is_empty() {
        return;
    }
    let mut list: Vec<Value> = metadata
        .get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for value in values {
        if !list.contains(&value) {
            list.push(value);
        }
    }
    metadata.insert(key.to_owned(), Value::Array(list));
}

async fn record_early_imports(
    importer: &dyn DownloadImporter,
    download_id: uuid::Uuid,
    placed_targets: &[TargetFile],
    failed_paths: &[String],
) {
    let Ok(Some(current)) = importer.get_download(download_id).await else {
        return;
    };
    let mut metadata = topic_map(current.metadata.as_ref());
    let paths: Vec<Value> = placed_targets
        .iter()
        .map(|target| Value::String(target.path.clone()))
        .collect();
    let episode_ids: Vec<Value> = placed_targets
        .iter()
        .filter_map(|target| target.episode_id.map(|id| Value::String(id.to_string())))
        .collect();
    let failed: Vec<Value> = failed_paths
        .iter()
        .map(|path| Value::String(path.clone()))
        .collect();
    append_uniq(&mut metadata, "early_imported_paths", paths);
    append_uniq(&mut metadata, "early_imported_episode_ids", episode_ids);
    append_uniq(&mut metadata, "early_import_failed_paths", failed);
    if let Err(error) = importer
        .update_download_metadata(download_id, Value::Object(metadata))
        .await
    {
        tracing::warn!(download_id = %download_id, %error, "Failed to record early imports");
    }
}

pub(crate) async fn run(
    lib: &Library,
    importer: &dyn DownloadImporter,
    ctx: &ImportContext,
    args: &ImportArgs,
) -> PartialRun {
    if ctx.download.completed_at.is_some() {
        tracing::info!(download_id = %ctx.download.id, "Early import skipped: download already complete");
        return PartialRun::Ok;
    }
    let Some(targets) = args.target_files.as_ref().filter(|t| !t.is_empty()) else {
        tracing::info!(download_id = %ctx.download.id, "Early import skipped: no target files");
        return PartialRun::Ok;
    };
    let library_path = match lib.resolve_import_library_path(ctx).await {
        Ok(Some(lp)) => lp,
        Ok(None) => {
            tracing::warn!(download_id = %ctx.download.id, "Early import skipped: no library path");
            return PartialRun::Cancel(ImportError::NoLibraryPath);
        }
        Err(error) => return PartialRun::Cancel(ImportError::Storage(error.to_string())),
    };
    let mut partial_args = args.clone();
    partial_args.move_source = false;
    partial_args.rename_files = library_path.auto_rename;

    let mut placed_targets: Vec<TargetFile> = Vec::new();
    let mut failed_paths: Vec<String> = Vec::new();
    for target in targets {
        match placement::place_target(lib, ctx, target, &library_path, &partial_args).await {
            Ok(_) => placed_targets.push(target.clone()),
            Err(reason) => {
                tracing::warn!(
                    path = %target.path,
                    download_id = %ctx.download.id,
                    reason = %reason.inspect(),
                    "Early import left file for the full import"
                );
                failed_paths.push(target.path.clone());
            }
        }
    }
    if !placed_targets.is_empty() || !failed_paths.is_empty() {
        record_early_imports(importer, ctx.download.id, &placed_targets, &failed_paths).await;
    }
    if !placed_targets.is_empty() {
        lib.notify_media_servers(None).await;
        tracing::info!(
            download_id = %ctx.download.id,
            placed = placed_targets.len(),
            "Early import placed files"
        );
    }
    PartialRun::Partial
}

/// `Partial.exclude_early/2`: drops files already placed by an early import.
pub(crate) fn exclude_early(
    files: Vec<placement::SourceFile>,
    download: &crate::hooks::DownloadRecord,
) -> Vec<placement::SourceFile> {
    let early: std::collections::HashSet<String> = download
        .metadata
        .as_ref()
        .and_then(|m| m.get("early_imported_paths"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if early.is_empty() {
        return files;
    }
    files
        .into_iter()
        .filter(|file| !early.contains(&file.path))
        .collect()
}

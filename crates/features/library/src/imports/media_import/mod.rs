//! `Mydia.Jobs.MediaImport`: importing completed downloads into the library.

pub(crate) mod content_probe;
pub(crate) mod failure;
pub(crate) mod listing;
pub(crate) mod partial;
pub(crate) mod paths;
pub(crate) mod placement;

use async_trait::async_trait;
use chrono::SecondsFormat;
use mydia_db::types::DbUuid;
use mydia_jobs::{Job, JobState, Jobs, Outcome, Unique, UniqueStates, Worker, WorkerDef};
use sea_orm::EntityTrait as _;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::Library;
use crate::entities::{episodes, media_items};
use crate::hooks::{
    DownloadImportComplete, DownloadImportFailure, DownloadImporter, DownloadRecord,
};

use failure::{ImportError, calculate_backoff};
use listing::Listing;
use placement::{FileImportResult, FileOutcome, OrganizeSuccess, SourceFile};

/// `use Oban.Worker, queue: :default, max_attempts: 1000,
/// unique: [period: 600, keys: [:download_id, :partial],
/// states: [:suspended, :available, :scheduled, :executing, :retryable]]`.
pub const MEDIA_IMPORT: WorkerDef = WorkerDef::new("Mydia.Jobs.MediaImport")
    .queue("default")
    .max_attempts(1000)
    .unique(
        Unique::new()
            .period(600)
            .keys(&["download_id", "partial"])
            .states(UniqueStates::Incomplete),
    );

const PARTIAL_WAIT_SECONDS: u64 = 30;
const REMOTE_FETCH_WAIT_SECONDS: u64 = 300;
const MAX_SNOOZE_COUNT: i64 = 12;
const SNOOZE_INTERVAL_SECONDS: i64 = 300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TargetFile {
    pub path: String,
    pub episode_id: Option<Uuid>,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "fields are Elixir MediaImport.Args' independent boolean options"
)]
#[derive(Debug, Clone)]
pub(crate) struct ImportArgs {
    pub download_id: Option<Uuid>,
    pub target_files: Option<Vec<TargetFile>>,
    pub save_path: Option<String>,
    pub snooze_count: i64,
    pub use_hardlinks: bool,
    pub move_source: bool,
    pub rename_files: bool,
    pub partial: bool,
}

impl Default for ImportArgs {
    fn default() -> Self {
        Self {
            download_id: None,
            target_files: None,
            save_path: None,
            snooze_count: 0,
            use_hardlinks: true,
            move_source: false,
            rename_files: false,
            partial: false,
        }
    }
}

impl ImportArgs {
    pub(crate) fn parse(raw: &Value) -> Self {
        let Some(object) = raw.as_object() else {
            return Self::default();
        };
        let download_id = object
            .get("download_id")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());
        let target_files = object
            .get("target_files")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_object)
                    .filter_map(|target| {
                        let path = target.get("path").and_then(Value::as_str)?.to_owned();
                        let episode_id = target
                            .get("episode_id")
                            .and_then(Value::as_str)
                            .and_then(|s| Uuid::parse_str(s).ok());
                        Some(TargetFile { path, episode_id })
                    })
                    .collect::<Vec<_>>()
            });
        let save_path = object
            .get("save_path")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let snooze_count = object
            .get("snooze_count")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let use_hardlinks = object.get("use_hardlinks") != Some(&Value::Bool(false));
        let rename_files = object.get("rename_files") == Some(&Value::Bool(true));
        let partial = object.get("partial") == Some(&Value::Bool(true));
        Self {
            download_id,
            target_files,
            save_path,
            snooze_count,
            use_hardlinks,
            move_source: false,
            rename_files,
            partial,
        }
    }
}

pub(crate) struct ImportContext {
    pub download: DownloadRecord,
    pub item: Option<media_items::Model>,
    pub episode: Option<episodes::Model>,
}

async fn import_context(
    lib: &Library,
    download: DownloadRecord,
) -> Result<ImportContext, ImportError> {
    let item = match download.media_item_id {
        Some(id) => media_items::Entity::find_by_id(DbUuid(id))
            .one(lib.db.conn())
            .await
            .map_err(|_| ImportError::DatabaseError)?,
        None => None,
    };
    let episode = match download.episode_id {
        Some(id) => episodes::Entity::find_by_id(DbUuid(id))
            .one(lib.db.conn())
            .await
            .map_err(|_| ImportError::DatabaseError)?,
        None => None,
    };
    Ok(ImportContext {
        download,
        item,
        episode,
    })
}

fn topic_map(metadata: Option<&Value>) -> Map<String, Value> {
    metadata
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn parse_list_error(error: &str) -> ImportError {
    if error == "no_client" {
        return ImportError::NoClient;
    }
    if error == "client_error" {
        return ImportError::ClientError;
    }
    if error == "no_files" {
        return ImportError::NoFiles;
    }
    if error == "database_error" {
        return ImportError::DatabaseError;
    }
    if error == "remote_fetch_pending" {
        return ImportError::RemoteFetchPending;
    }
    if error == "remote_fetch_failed" {
        return ImportError::RemoteFetchFailed;
    }
    if let Some(rest) = error.strip_prefix("scoped_files_missing:") {
        return ImportError::ScopedFilesMissing(rest.parse::<usize>().unwrap_or(0));
    }
    if let Some(rest) = error.strip_prefix("save_path_is_download_root:") {
        return ImportError::SavePathIsDownloadRoot(rest.to_owned());
    }
    if let Some(rest) = error.strip_prefix("path_not_found:") {
        return ImportError::PathNotFound(rest.to_owned());
    }
    if let Some(rest) = error.strip_prefix("path_not_accessible:") {
        return ImportError::PathNotAccessible(rest.to_owned());
    }
    if let Some(rest) = error.strip_prefix("path_mapping_mismatch:") {
        return ImportError::PathMappingMismatch(rest.to_owned());
    }
    ImportError::Other(error.to_owned())
}

impl Library {
    async fn record_import_failure(
        &self,
        importer: &dyn DownloadImporter,
        ctx: &ImportContext,
        error: &ImportError,
        attempt: i32,
        terminal: bool,
    ) {
        let message = error.format_import_error(ctx);
        let mut failure = DownloadImportFailure::new(message, attempt, terminal);
        if let Some(tag) = error.failure_reason_tag() {
            failure = failure.with_reason(tag);
        }
        if let Some(path) = error.reported_path() {
            failure = failure.with_reported_path(path);
        }
        if let Err(error) = importer
            .record_import_failure(ctx.download.id, failure)
            .await
        {
            tracing::error!(
                download_id = %ctx.download.id,
                %error,
                "Failed to update retry metadata"
            );
        }
    }

    async fn run_media_import_job(
        &self,
        download_id: Uuid,
        raw_args: &Value,
        args: &ImportArgs,
        attempt: i32,
        jobs: Option<&Jobs>,
    ) -> Outcome {
        let Some(importer) = self.download_importer.clone() else {
            return Outcome::Error("download importer unavailable".into());
        };
        let download = match importer.get_download(download_id).await {
            Ok(Some(download)) => download,
            Ok(None) => {
                tracing::info!(
                    download_id = %download_id,
                    "Media import short-circuit: download row no longer exists"
                );
                return Outcome::Ok;
            }
            Err(error) => return Outcome::Error(error),
        };
        if download.removal_requested_at.is_some() {
            tracing::info!(
                download_id = %download_id,
                "Media import short-circuit: removal requested"
            );
            return Outcome::Ok;
        }
        if download.imported_at.is_some() {
            tracing::debug!(
                download_id = %download_id,
                "Media import short-circuit: download already imported"
            );
            return Outcome::Ok;
        }
        let ctx = match import_context(self, download.clone()).await {
            Ok(ctx) => ctx,
            Err(error) => return Outcome::Error(error.inspect()),
        };
        if args.partial {
            return match partial::run(self, importer.as_ref(), &ctx, args).await {
                partial::PartialRun::Ok | partial::PartialRun::Partial => Outcome::Ok,
                partial::PartialRun::Cancel(error) => Outcome::Cancel(error.inspect()),
            };
        }
        if partial_executing(download_id, jobs).await {
            tracing::info!(
                download_id = %download_id,
                "Media import waiting for a running early import"
            );
            return Outcome::Snooze(PARTIAL_WAIT_SECONDS);
        }
        let download = match importer.get_download(download_id).await {
            Ok(Some(download)) => download,
            Ok(None) => return Outcome::Ok,
            Err(error) => return Outcome::Error(error),
        };
        let ctx = match import_context(self, download).await {
            Ok(ctx) => ctx,
            Err(error) => return Outcome::Error(error.inspect()),
        };
        if ctx.download.completed_at.is_none() {
            return self
                .handle_incomplete_download(importer.as_ref(), &ctx, args, raw_args, attempt, jobs)
                .await;
        }
        self.run_full_import(importer.as_ref(), &ctx, args, attempt)
            .await
    }

    async fn handle_incomplete_download(
        &self,
        importer: &dyn DownloadImporter,
        ctx: &ImportContext,
        args: &ImportArgs,
        raw_args: &Value,
        attempt: i32,
        jobs: Option<&Jobs>,
    ) -> Outcome {
        if args.snooze_count >= MAX_SNOOZE_COUNT {
            tracing::warn!(
                download_id = %ctx.download.id,
                snooze_count = args.snooze_count,
                "Download not completed after {MAX_SNOOZE_COUNT} snoozes (~1 hour), marking as failed"
            );
            let error = ImportError::DownloadNotCompleted;
            self.record_import_failure(importer, ctx, &error, attempt, false)
                .await;
            return Outcome::Error(error.inspect());
        }
        let Some(jobs) = jobs else {
            return Outcome::Error("job engine unavailable".into());
        };
        let mut new_args = raw_args.as_object().cloned().unwrap_or_default();
        new_args.insert("snooze_count".into(), json!(args.snooze_count + 1));
        if !new_args.contains_key("partial") {
            new_args.insert("partial".into(), json!(false));
        }
        let job = MEDIA_IMPORT
            .new_job(Value::Object(new_args))
            .schedule_in(SNOOZE_INTERVAL_SECONDS)
            .unique(
                Unique::new()
                    .period(600)
                    .keys(&["download_id", "partial"])
                    .states(UniqueStates::List(&[
                        JobState::Suspended,
                        JobState::Available,
                        JobState::Scheduled,
                        JobState::Retryable,
                    ])),
            );
        match jobs.insert(job).await {
            Ok(_) => {
                tracing::info!(
                    download_id = %ctx.download.id,
                    "Download not completed, scheduling retry import job"
                );
                Outcome::Ok
            }
            Err(error) => {
                tracing::error!(
                    download_id = %ctx.download.id,
                    %error,
                    "Failed to schedule snooze retry job"
                );
                Outcome::Ok
            }
        }
    }

    async fn run_full_import(
        &self,
        importer: &dyn DownloadImporter,
        ctx: &ImportContext,
        args: &ImportArgs,
        attempt: i32,
    ) -> Outcome {
        let mut run_args = args.clone();
        let result = match importer.consumes_source(&ctx.download).await {
            Ok(consumes) => {
                run_args.move_source = consumes;
                self.import_download(importer, ctx, &run_args).await
            }
            Err(error) => Err(parse_list_error(&error)),
        };
        match result {
            Ok(()) => Outcome::Ok,
            Err(ImportError::RemoteFetchPending) => {
                tracing::info!(
                    download_id = %ctx.download.id,
                    "Media import waiting for the files to be fetched"
                );
                Outcome::Snooze(REMOTE_FETCH_WAIT_SECONDS)
            }
            // Recording this would replace the reason the fetch recorded.
            Err(error @ ImportError::RemoteFetchFailed) => Outcome::Cancel(error.inspect()),
            Err(error) => {
                let terminal = error.is_terminal(attempt);
                self.record_import_failure(importer, ctx, &error, attempt, terminal)
                    .await;
                if terminal {
                    Outcome::Cancel(error.inspect())
                } else {
                    Outcome::Error(error.inspect())
                }
            }
        }
    }

    async fn import_download(
        &self,
        importer: &dyn DownloadImporter,
        ctx: &ImportContext,
        args: &ImportArgs,
    ) -> Result<(), ImportError> {
        if let Some(targets) = args.target_files.as_ref().filter(|t| !t.is_empty()) {
            return self
                .process_targeted_import(importer, ctx, targets, args)
                .await;
        }
        let files = match importer
            .list_download_files(&ctx.download, args.save_path.as_deref())
            .await
        {
            Ok(files) => files,
            Err(error) => return Err(parse_list_error(&error)),
        };
        if files.is_empty() {
            tracing::error!(download_id = %ctx.download.id, "No files found for download");
            return Err(ImportError::NoFiles);
        }
        let source_files: Vec<SourceFile> = files.into_iter().map(SourceFile::from_hook).collect();
        self.process_import(importer, ctx, &source_files, args)
            .await
    }

    /// The folder this listing came in: below the client's save path (the
    /// job's, else the one recorded on the download) when it holds the files.
    async fn listing_root(
        importer: &dyn DownloadImporter,
        ctx: &ImportContext,
        files: &[SourceFile],
        args: &ImportArgs,
    ) -> Result<String, ImportError> {
        let recorded = ctx
            .download
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.get("save_path"))
            .and_then(Value::as_str);
        let save_path = match args.save_path.as_deref().or(recorded) {
            Some(path) if !path.is_empty() => Some(
                importer
                    .map_path(&ctx.download, path)
                    .await
                    .map_err(|_| ImportError::DatabaseError)?,
            ),
            _ => None,
        };
        Ok(listing::download_root(files, save_path.as_deref()))
    }

    async fn process_import(
        &self,
        importer: &dyn DownloadImporter,
        ctx: &ImportContext,
        files: &[SourceFile],
        args: &ImportArgs,
    ) -> Result<(), ImportError> {
        let root = Self::listing_root(importer, ctx, files, args).await?;
        let library_path = match self.resolve_import_library_path(ctx).await {
            Ok(library_path) => library_path,
            Err(error) => {
                let result = Err(ImportError::Storage(error.to_string()));
                return self
                    .snapshot_candidates_on_failure(importer, result, files, ctx, "unknown", &root)
                    .await;
            }
        };
        let result = match library_path.as_ref() {
            None => {
                tracing::error!(download_id = %ctx.download.id, "Could not determine library path for download");
                Err(ImportError::NoLibraryPath)
            }
            Some(library_path) => {
                let mut run_args = args.clone();
                run_args.rename_files = library_path.auto_rename;
                let remaining = partial::exclude_early(files.to_vec(), &ctx.download);
                let early_import = remaining.len() != files.len();
                let remaining = Listing {
                    files: remaining,
                    root: &root,
                };
                self.do_process_import(
                    importer,
                    ctx,
                    &remaining,
                    early_import,
                    library_path,
                    &run_args,
                )
                .await
            }
        };
        let library_type = library_path
            .as_ref()
            .map_or("unknown", |lp| lp.r#type.as_str());
        self.snapshot_candidates_on_failure(importer, result, files, ctx, library_type, &root)
            .await
    }

    async fn snapshot_candidates_on_failure(
        &self,
        importer: &dyn DownloadImporter,
        result: Result<(), ImportError>,
        files: &[SourceFile],
        ctx: &ImportContext,
        library_type: &str,
        root: &str,
    ) -> Result<(), ImportError> {
        if result.is_ok() {
            return result;
        }
        let candidates = listing::build_candidates(files, library_type, root).await;
        match importer.get_download(ctx.download.id).await {
            Ok(Some(current)) => {
                let mut metadata = topic_map(current.metadata.as_ref());
                metadata.insert("import_candidates".into(), candidates);
                metadata.insert(
                    "import_candidates_at".into(),
                    json!(self.clock.now().to_rfc3339_opts(SecondsFormat::Secs, true)),
                );
                if let Err(error) = importer
                    .update_download_metadata(ctx.download.id, Value::Object(metadata))
                    .await
                {
                    tracing::warn!(
                        download_id = %ctx.download.id,
                        %error,
                        "Failed to store import candidates"
                    );
                }
            }
            Ok(None) => {
                tracing::info!(
                    download_id = %ctx.download.id,
                    "Skipping import candidate snapshot: download row no longer exists"
                );
            }
            Err(error) => {
                tracing::warn!(
                    download_id = %ctx.download.id,
                    %error,
                    "Failed to read download for import candidate snapshot"
                );
            }
        }
        result
    }

    /// `do_process_import/5`, and with `early_import` (files were placed while
    /// the download still ran) `process_after_early_import/6`: then nothing
    /// left to import is a finished import, not a failure.
    async fn do_process_import(
        &self,
        importer: &dyn DownloadImporter,
        ctx: &ImportContext,
        listing: &Listing<'_>,
        early_import: bool,
        library_path: &crate::hooks::LibraryPathData,
        args: &ImportArgs,
    ) -> Result<(), ImportError> {
        let result = if early_import && listing.files.is_empty() {
            Ok(OrganizeSuccess::default())
        } else {
            placement::organize_and_import_files(self, ctx, listing, library_path, args).await
        };
        let success = match result {
            Ok(success) => success,
            Err(ImportError::NoImportableFiles) if early_import => OrganizeSuccess::default(),
            Err(ImportError::AllFilesUnresolved) if early_import => OrganizeSuccess {
                unresolved: true,
                ..OrganizeSuccess::default()
            },
            Err(reason) => {
                tracing::error!(
                    download_id = %ctx.download.id,
                    reason = %reason.inspect(),
                    "Failed to import files"
                );
                return Err(reason);
            }
        };
        self.finish_import_success(importer, ctx, success, library_path, args)
            .await
    }

    async fn finish_import_success(
        &self,
        importer: &dyn DownloadImporter,
        ctx: &ImportContext,
        success: OrganizeSuccess,
        library_path: &crate::hooks::LibraryPathData,
        args: &ImportArgs,
    ) -> Result<(), ImportError> {
        let partial_pack = placement::detect_partial_pack(ctx, &success.delivered_episodes);
        // The metadata written below is based on this row: the one read before
        // the import would put back an older list of unresolved files.
        let updated_download = importer
            .get_download(ctx.download.id)
            .await
            .map_err(|error| {
                tracing::warn!(download_id = %ctx.download.id, %error, "Failed to read the download back");
                ImportError::DatabaseError
            })?
            .unwrap_or_else(|| ctx.download.clone());
        // Decided by this attempt: the flag and list on the row may be those
        // of an earlier one whose files are resolved by now.
        let has_unresolved = success.unresolved;
        let match_status = if has_unresolved {
            Some("unresolved_files".to_owned())
        } else {
            partial_pack.map(str::to_owned)
        };
        let mut metadata = topic_map(updated_download.metadata.as_ref());
        let cleared = !has_unresolved && metadata.remove("unresolved_files").is_some();
        if let Some(placement) = &success.placement {
            metadata.insert("import_placement".into(), placement.clone());
        }
        let metadata = (cleared || success.placement.is_some()).then_some(Value::Object(metadata));
        let update = DownloadImportComplete {
            imported_at: self.clock.now(),
            match_status,
            metadata,
            clear_retry: true,
        };
        record_import_success(importer, ctx, update).await?;
        if !has_unresolved && let Err(error) = importer.remove_from_client(&ctx.download).await {
            tracing::warn!(
                download_id = %ctx.download.id,
                %error,
                "Post-import client removal failed"
            );
        }
        placement::cleanup_sources(
            self,
            importer,
            &success.placed_sources,
            args,
            ctx,
            &library_path.r#type,
            !has_unresolved,
        )
        .await;
        tracing::info!(
            download_id = %ctx.download.id,
            has_unresolved,
            "Download marked as imported"
        );
        if has_unresolved {
            tracing::info!(download_id = %ctx.download.id, "Partial import complete, unresolved files flagged");
        }
        // Write NFO metadata files when enabled for this library path
        // (`MediaImport.finish_import/6`): after the download row and source
        // cleanup, before notifying native media servers.
        if let Some(media_item_id) = ctx.download.media_item_id {
            self.write_media_nfos(media_item_id).await;
        }
        self.notify_media_servers(None).await;
        Ok(())
    }

    async fn process_targeted_import(
        &self,
        importer: &dyn DownloadImporter,
        ctx: &ImportContext,
        targets: &[TargetFile],
        args: &ImportArgs,
    ) -> Result<(), ImportError> {
        let library_path = match self.resolve_import_library_path(ctx).await {
            Ok(Some(lp)) => lp,
            Ok(None) => {
                tracing::error!(download_id = %ctx.download.id, "Could not determine library path for targeted import");
                return Err(ImportError::NoLibraryPath);
            }
            Err(error) => return Err(ImportError::Storage(error.to_string())),
        };
        self.do_process_targeted_import(importer, ctx, targets, &library_path, args)
            .await
    }

    async fn do_process_targeted_import(
        &self,
        importer: &dyn DownloadImporter,
        ctx: &ImportContext,
        targets: &[TargetFile],
        library_path: &crate::hooks::LibraryPathData,
        args: &ImportArgs,
    ) -> Result<(), ImportError> {
        let mut results: Vec<Result<crate::entities::media_files::Model, ImportError>> =
            Vec::with_capacity(targets.len());
        for target in targets {
            results.push(placement::place_target(self, ctx, target, library_path, args).await);
        }
        let errors: Vec<ImportError> = results
            .iter()
            .filter_map(|r| r.as_ref().err().cloned())
            .collect();
        if errors.is_empty() {
            let file_results: Vec<FileImportResult> = targets
                .iter()
                .zip(results)
                .map(|(_target, result)| {
                    FileImportResult::from(match result {
                        Ok(model) => FileOutcome::Imported(Box::new(model)),
                        Err(reason) => FileOutcome::Error(reason),
                    })
                })
                .collect();
            let target_paths: Vec<String> = targets.iter().map(|t| t.path.clone()).collect();
            let placed = placement::placed_sources(&target_paths, &file_results);
            let placement =
                placement::placement_summary(&target_paths, &file_results, library_path, args);
            let mut metadata = topic_map(ctx.download.metadata.as_ref());
            metadata.remove("unresolved_files");
            metadata.remove("import_candidates");
            metadata.remove("import_candidates_at");
            if let Some(placement) = placement {
                metadata.insert("import_placement".into(), placement);
            }
            let update = DownloadImportComplete {
                imported_at: self.clock.now(),
                match_status: None,
                metadata: Some(Value::Object(metadata)),
                clear_retry: true,
            };
            record_import_success(importer, ctx, update).await?;
            placement::cleanup_sources(
                self,
                importer,
                &placed,
                args,
                ctx,
                &library_path.r#type,
                true,
            )
            .await;
            self.notify_media_servers(None).await;
            return Ok(());
        }
        tracing::warn!(
            download_id = %ctx.download.id,
            error_count = errors.len(),
            "Partial targeted import failure"
        );
        let representative = errors
            .into_iter()
            .next()
            .unwrap_or(ImportError::PartialImport);
        Err(ImportError::PartialImportReason(Box::new(representative)))
    }
}

/// Marks the download imported. Comes before the torrent leaves the client and
/// before sources are cleaned up: a failure fails the attempt with both still
/// there, so the retry can import again.
async fn record_import_success(
    importer: &dyn DownloadImporter,
    ctx: &ImportContext,
    update: DownloadImportComplete,
) -> Result<(), ImportError> {
    importer
        .record_import_success(ctx.download.id, update)
        .await
        .map_err(|error| {
            tracing::error!(
                download_id = %ctx.download.id,
                %error,
                "Failed to mark download as imported"
            );
            ImportError::DatabaseError
        })
}

/// Whether an early import of the download is running right now.
async fn partial_executing(download_id: Uuid, jobs: Option<&Jobs>) -> bool {
    let Some(jobs) = jobs else {
        return false;
    };
    let live = jobs.live_jobs(MEDIA_IMPORT.name).await.unwrap_or_default();
    live.iter().any(|job| {
        job.state == JobState::Executing
            && matches!(job.arg("partial"), Some(Value::Bool(true)))
            && job
                .arg("download_id")
                .and_then(Value::as_str)
                .is_some_and(|s| s == download_id.to_string())
    })
}

/// `Mydia.Jobs.MediaImport` worker.
pub struct MediaImportWorker {
    lib: Library,
    jobs: Option<Jobs>,
}

impl MediaImportWorker {
    pub fn new(lib: Library) -> Self {
        Self { lib, jobs: None }
    }

    #[must_use]
    pub fn with_jobs(mut self, jobs: Jobs) -> Self {
        self.jobs = Some(jobs);
        self
    }
}

#[async_trait]
impl Worker for MediaImportWorker {
    fn def(&self) -> &WorkerDef {
        &MEDIA_IMPORT
    }

    fn backoff(&self, job: &Job) -> u64 {
        calculate_backoff(job.attempt)
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let args = ImportArgs::parse(&job.args);
        let Some(download_id) = args.download_id else {
            return Outcome::Discard("invalid MediaImport args: missing download_id".into());
        };
        self.lib
            .run_media_import_job(
                download_id,
                &job.args,
                &args,
                job.attempt,
                self.jobs.as_ref(),
            )
            .await
    }
}

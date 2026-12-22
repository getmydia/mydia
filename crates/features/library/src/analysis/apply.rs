//! `Mydia.Library.Analysis`: applying an analysis outcome to a
//! `media_files` row, the repair write, the reset, and the operator refresh.

use std::path::PathBuf;

use mydia_db::dialect::{comparable_timestamp, json_text};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_media::Tools;
use sea_orm::sea_query::{Expr, ExprTrait as _, SimpleExpr};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::analyzer::{self, AnalysisError, FileAnalysisResult};
use super::codec::{normalize_audio_codec, normalize_video_codec};
use crate::entities::media_files::{self, Column};
use crate::files::absolute_path;
use crate::{Library, LibraryError};

/// How many guarded writes `apply_analysis` and the repair try before
/// giving up on a row that keeps changing underneath them.
const WRITE_ATTEMPTS: usize = 4;

/// `last_analysis_error` is cut to this many characters.
const MAX_ERROR_LENGTH: usize = 2048;

/// `FileMetadata`'s known keys: a null value under one of them is dropped
/// when the metadata is rewritten (`FileMetadata.to_map/1`).
const KNOWN_KEYS: &[&str] = &[
    "duration",
    "container",
    "format_name",
    "width",
    "height",
    "source",
    "audio_codec_raw",
    "video_profile_idc",
    "video_level_idc",
    "video_constraint_set",
    "hevc_profile_idc",
    "hevc_tier_flag",
    "hevc_level_idc",
    "vp9_profile",
    "vp9_level",
    "av1_profile",
    "av1_level",
    "av1_tier",
    "bit_depth",
    "streams",
];

/// What `apply_analysis` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// The tech columns were written (`:ok`).
    Applied,
    /// Another writer analyzed the row first, or it is gone.
    AlreadyAnalyzed,
    /// The analysis failed; the attempt was charged (`{:error, reason}`).
    Failed(AnalysisError),
}

/// What `repair_file_metadata` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepairOutcome {
    Repaired,
    /// No row matched the repair guard (`{:error, :not_found}`).
    NotFound,
    /// The file could not be analyzed; ffprobe failures charge an attempt.
    Failed(AnalysisError),
}

/// Where a file's bytes are, as far as this slice can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FileLocation {
    Local(PathBuf),
    /// On an `s3://` library root: its library root and relative path.
    Remote {
        root: String,
        rel: String,
    },
    /// No library path, relative path or known root.
    Unresolved,
}

/// `FileMetadata` merge: the result's fields over the stored map, unknown
/// keys kept, known keys holding null dropped.
pub(crate) fn merge_metadata(
    current: Option<&str>,
    result: &FileAnalysisResult,
    audio_codec_raw: bool,
) -> String {
    let mut map = match current.and_then(|t| serde_json::from_str::<Value>(t).ok()) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    map.retain(|k, v| !(Value::is_null(v) && KNOWN_KEYS.contains(&k.as_str())));
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(v) = value {
            map.insert(key.to_owned(), v);
        }
    };
    put("duration", result.duration.map(Value::from));
    put("container", result.container.clone().map(Value::from));
    put("width", result.width.map(Value::from));
    put("height", result.height.map(Value::from));
    put(
        "streams",
        Some(Value::Array(
            result.streams.iter().cloned().map(Value::Object).collect(),
        )),
    );
    if audio_codec_raw {
        put(
            "audio_codec_raw",
            result.audio_codec.clone().map(Value::from),
        );
    }
    Value::Object(map).to_string()
}

fn error_text(reason: &AnalysisError) -> String {
    reason
        .elixir_text()
        .chars()
        .take(MAX_ERROR_LENGTH)
        .collect()
}

impl Library {
    fn now_seconds(&self) -> UtcSeconds {
        UtcSeconds::new(self.clock.now())
    }

    fn ts_eq(&self, column: Column, at: UtcSeconds) -> SimpleExpr {
        let backend = self.db.backend();
        comparable_timestamp(backend, Expr::col((media_files::Entity, column)))
            .eq(comparable_timestamp(backend, Expr::val(at)))
    }

    /// The location of `row`'s file, through the library-path hook.
    pub(crate) async fn file_location(
        &self,
        row: &media_files::Model,
    ) -> Result<FileLocation, LibraryError> {
        let Some(lp) = row.library_path_id else {
            return Ok(FileLocation::Unresolved);
        };
        let roots = self.library_roots(&[lp.0]).await?;
        let root = roots.get(&lp.0).map(String::as_str);
        if let Some(root) = root.filter(|r| r.starts_with("s3://")) {
            return Ok(match row.relative_path.as_deref() {
                Some(rel) if !rel.is_empty() => FileLocation::Remote {
                    root: root.to_owned(),
                    rel: rel.to_owned(),
                },
                _ => FileLocation::Unresolved,
            });
        }
        Ok(absolute_path(root, row.relative_path.as_deref())
            .map_or(FileLocation::Unresolved, FileLocation::Local))
    }

    /// `FileAnalyzer.analyze/1` on a row: a local file or an S3 object read
    /// through a presigned URL (`Storage.input/1`).
    pub(crate) async fn analyze_file_row(
        &self,
        tools: Option<&Tools>,
        row: &media_files::Model,
    ) -> Result<FileAnalysisResult, AnalysisError> {
        match self
            .file_location(row)
            .await
            .map_err(|_| AnalysisError::PathNotResolved)?
        {
            FileLocation::Local(path) => analyzer::analyze(tools, &path).await,
            FileLocation::Remote { root, rel } => {
                let storage = self.storage();
                let source = storage
                    .source(&root, &rel)
                    .await
                    .map_err(|e| match e.kind {
                        crate::storage::StorageErrorKind::NotFound => AnalysisError::FileNotFound,
                        _ => AnalysisError::UnexpectedError,
                    })?;
                let input = source.input().await.map_err(|e| {
                    if e.is_not_found() {
                        AnalysisError::FileNotFound
                    } else {
                        AnalysisError::UnexpectedError
                    }
                })?;
                let size = source
                    .stat()
                    .await
                    .ok()
                    .and_then(|entry| i64::try_from(entry.size).ok());
                analyzer::analyze_input(tools, &input, size).await
            }
            FileLocation::Unresolved => Err(AnalysisError::PathNotResolved),
        }
    }

    /// `Library.apply_analysis/2`. A success is a guarded write (the row
    /// still un-analyzed and unchanged since read, retried when another
    /// writer touched it); a failure charges an attempt on a row that is
    /// still un-analyzed. A successful analysis of a file that supersedes
    /// another (`supersedes_media_file_id`) enqueues
    /// `Mydia.Jobs.UpgradeFinalize` (`maybe_enqueue_upgrade_finalize/1`).
    pub async fn apply_analysis(
        &self,
        file_id: Uuid,
        result: Result<FileAnalysisResult, AnalysisError>,
    ) -> Result<ApplyOutcome, LibraryError> {
        let result = match result {
            Ok(r) => r,
            Err(reason) => {
                media_files::Entity::update_many()
                    .col_expr(
                        Column::AnalysisAttempts,
                        Expr::col(Column::AnalysisAttempts).add(1),
                    )
                    .col_expr(
                        Column::LastAnalysisError,
                        Expr::value(Some(error_text(&reason))),
                    )
                    .col_expr(Column::UpdatedAt, Expr::value(self.now_seconds()))
                    .filter(Column::Id.eq(DbUuid(file_id)))
                    .filter(Column::AnalyzedAt.is_null())
                    .exec(self.db.conn())
                    .await?;
                return Ok(ApplyOutcome::Failed(reason));
            }
        };
        for _ in 0..WRITE_ATTEMPTS {
            let Some(current) = media_files::Entity::find_by_id(DbUuid(file_id))
                .one(self.db.conn())
                .await?
            else {
                return Ok(ApplyOutcome::AlreadyAnalyzed);
            };
            if current.analyzed_at.is_some() {
                return Ok(ApplyOutcome::AlreadyAnalyzed);
            }
            let metadata = merge_metadata(current.metadata.as_deref(), &result, true);
            let now = self.now_seconds();
            let written = success_update(&result, metadata, now)
                .filter(Column::Id.eq(DbUuid(file_id)))
                .filter(Column::AnalyzedAt.is_null())
                .filter(self.ts_eq(Column::UpdatedAt, current.updated_at))
                .exec(self.db.conn())
                .await?;
            if written.rows_affected == 1 {
                self.maybe_enqueue_upgrade_finalize(
                    file_id,
                    current.supersedes_media_file_id.map(|id| id.0),
                )
                .await;
                return Ok(ApplyOutcome::Applied);
            }
        }
        Ok(ApplyOutcome::AlreadyAnalyzed)
    }

    /// `Library.reset_analysis_state/1`: the row is un-analyzed again.
    /// `false` when it does not exist.
    pub async fn reset_analysis_state(&self, file_id: Uuid) -> Result<bool, LibraryError> {
        let done = media_files::Entity::update_many()
            .col_expr(Column::AnalyzedAt, Expr::value(None::<UtcSeconds>))
            .col_expr(Column::AnalysisAttempts, Expr::value(0))
            .col_expr(Column::LastAnalysisError, Expr::value(None::<String>))
            .col_expr(Column::UpdatedAt, Expr::value(self.now_seconds()))
            .filter(Column::Id.eq(DbUuid(file_id)))
            .exec(self.db.conn())
            .await?;
        Ok(done.rows_affected == 1)
    }

    /// The repair lane's guard: metadata lacks width, height or streams.
    pub(crate) fn repair_needed(&self) -> SimpleExpr {
        let backend = self.db.backend();
        let missing = |key: &str| {
            json_text(
                backend,
                Expr::col((media_files::Entity, Column::Metadata)),
                &[key],
            )
            .is_null()
        };
        missing("width")
            .or(missing("height"))
            .or(missing("streams"))
    }

    /// `Library.repair_file_metadata/1`: re-analyze an analyzed file in
    /// place. A missing file or unresolvable path fails without charging an
    /// attempt; an ffprobe failure charges one.
    pub async fn repair_file_metadata(
        &self,
        tools: Option<&Tools>,
        file_id: Uuid,
    ) -> Result<RepairOutcome, LibraryError> {
        let Some(row) = media_files::Entity::find_by_id(DbUuid(file_id))
            .one(self.db.conn())
            .await?
        else {
            return Ok(RepairOutcome::NotFound);
        };
        let result = match self.analyze_file_row(tools, &row).await {
            Ok(r) => r,
            Err(reason) => {
                if !matches!(
                    reason,
                    AnalysisError::FileNotFound | AnalysisError::PathNotResolved
                ) {
                    media_files::Entity::update_many()
                        .col_expr(
                            Column::AnalysisAttempts,
                            Expr::col(Column::AnalysisAttempts).add(1),
                        )
                        .col_expr(
                            Column::LastAnalysisError,
                            Expr::value(Some(error_text(&reason))),
                        )
                        .col_expr(Column::UpdatedAt, Expr::value(self.now_seconds()))
                        .filter(Column::Id.eq(DbUuid(file_id)))
                        .exec(self.db.conn())
                        .await?;
                }
                return Ok(RepairOutcome::Failed(reason));
            }
        };
        for _ in 0..WRITE_ATTEMPTS {
            let Some(current) = media_files::Entity::find_by_id(DbUuid(file_id))
                .one(self.db.conn())
                .await?
            else {
                return Ok(RepairOutcome::NotFound);
            };
            let metadata = merge_metadata(current.metadata.as_deref(), &result, false);
            let mut update = success_update(&result, metadata, self.now_seconds())
                .filter(Column::Id.eq(DbUuid(file_id)))
                .filter(self.ts_eq(Column::UpdatedAt, current.updated_at))
                .filter(self.repair_needed());
            update = match current.analyzed_at {
                Some(at) => update.filter(self.ts_eq(Column::AnalyzedAt, at)),
                // Ecto's `== ^nil` never matches.
                None => return Ok(RepairOutcome::NotFound),
            };
            if update.exec(self.db.conn()).await?.rows_affected == 1 {
                return Ok(RepairOutcome::Repaired);
            }
        }
        Ok(RepairOutcome::NotFound)
    }

    /// `Library.refresh_file_metadata/1` (the operator retry): clears the
    /// analysis state, re-runs ffprobe through [`Library::apply_analysis`]
    /// and stamps `verified_at` when the row is analyzed. `Ok(None)` when
    /// the row does not exist.
    pub async fn analyze_file(
        &self,
        tools: Option<&Tools>,
        file_id: Uuid,
    ) -> Result<Option<ApplyOutcome>, LibraryError> {
        let Some(row) = media_files::Entity::find_by_id(DbUuid(file_id))
            .one(self.db.conn())
            .await?
        else {
            return Ok(None);
        };
        if !self.reset_analysis_state(file_id).await? {
            return Ok(None);
        }
        let result = self.analyze_file_row(tools, &row).await;
        let outcome = self.apply_analysis(file_id, result).await?;
        if matches!(
            outcome,
            ApplyOutcome::Applied | ApplyOutcome::AlreadyAnalyzed
        ) {
            media_files::Entity::update_many()
                .col_expr(Column::VerifiedAt, Expr::value(Some(self.now_seconds())))
                .filter(Column::Id.eq(DbUuid(file_id)))
                .exec(self.db.conn())
                .await?;
        }
        Ok(Some(outcome))
    }
}

/// The UPDATE that writes a success: every tech column, `analyzed_at`,
/// attempts reset, the error cleared and `size` when known.
fn success_update(
    result: &FileAnalysisResult,
    metadata: String,
    now: UtcSeconds,
) -> sea_orm::UpdateMany<media_files::Entity> {
    let to_i32 = |v: Option<i64>| v.and_then(|n| i32::try_from(n).ok());
    let mut update = media_files::Entity::update_many()
        .col_expr(
            Column::Codec,
            Expr::value(normalize_video_codec(result.codec.as_deref())),
        )
        .col_expr(
            Column::AudioCodec,
            Expr::value(normalize_audio_codec(result.audio_codec.as_deref())),
        )
        .col_expr(Column::Resolution, Expr::value(result.resolution.clone()))
        .col_expr(Column::Bitrate, Expr::value(to_i32(result.bitrate)))
        .col_expr(
            Column::HdrFormat,
            Expr::value(result.hdr.base.map(|b| b.as_str().to_owned())),
        )
        .col_expr(
            Column::DolbyVisionProfile,
            Expr::value(to_i32(result.hdr.dv_profile)),
        )
        .col_expr(
            Column::DolbyVisionBlCompatId,
            Expr::value(to_i32(result.hdr.bl_compat_id)),
        )
        .col_expr(Column::Metadata, Expr::value(Some(metadata)))
        .col_expr(Column::AnalyzedAt, Expr::value(Some(now)))
        .col_expr(Column::AnalysisAttempts, Expr::value(0))
        .col_expr(Column::LastAnalysisError, Expr::value(None::<String>))
        .col_expr(Column::UpdatedAt, Expr::value(now));
    if let Some(size) = result.size {
        update = update.col_expr(Column::Size, Expr::value(Some(size)));
    }
    update
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn metadata_merge_keeps_unknown_keys_and_drops_known_nulls() {
        let result = FileAnalysisResult {
            duration: Some(12.0),
            container: Some("mkv".into()),
            width: Some(1280),
            height: Some(720),
            audio_codec: Some("AAC Stereo".into()),
            ..FileAnalysisResult::default()
        };
        let merged: Value = serde_json::from_str(&merge_metadata(
            Some(r#"{"trashed_missing": true, "source": null, "duration": 1.0, "x": null}"#),
            &result,
            true,
        ))
        .unwrap();
        assert_eq!(
            merged,
            json!({"trashed_missing": true, "x": null, "duration": 12.0, "container": "mkv",
                   "width": 1280, "height": 720, "streams": [], "audio_codec_raw": "AAC Stereo"})
        );
        let merged: Value =
            serde_json::from_str(&merge_metadata(None, &FileAnalysisResult::default(), false))
                .unwrap();
        assert_eq!(merged, json!({"streams": []}));
    }
}

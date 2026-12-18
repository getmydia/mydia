//! `Candidates.ensure_codec_info/1`: the on-play fallback that analyzes a
//! never-analyzed file before streaming decides how to serve it.

use std::ffi::OsString;

use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_media::{Tool, Tools};
use sea_orm::EntityTrait as _;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait as _, QueryFilter as _};
use serde_json::{Map, Value};

use super::MAX_ATTEMPTS;
use super::analyzer::FFPROBE_TIMEOUT;
use super::apply::ApplyOutcome;
use crate::Library;
use crate::PlayableFile;
use crate::entities::media_files;

impl Library {
    /// `Candidates.ensure_codec_info/1`. A file never analyzed (with
    /// attempts left) is probed now through [`Library::apply_analysis`] and
    /// returned as stored afterwards; an analyzed file without a duration
    /// gets one from ffprobe, written to `metadata.duration`. Anything that
    /// fails leaves `file` as it was. Local files and S3 objects (through a
    /// presigned URL, `Storage.input/1`) are handled alike.
    // SIMPLIFIED(job:Mydia.Jobs.FileAnalysis): only streaming candidates call this
    // on-play fallback; Elixir also calls it from the raw stream controller.
    pub async fn ensure_codec_info(&self, file: PlayableFile) -> PlayableFile {
        let Ok(Some(row)) = media_files::Entity::find_by_id(DbUuid(file.id))
            .one(self.db.conn())
            .await
        else {
            return file;
        };
        let tools = Tools::from_env().ok();
        if row.analyzed_at.is_none() {
            if row.analysis_attempts >= MAX_ATTEMPTS {
                return file;
            }
            let result = self.analyze_file_row(tools.as_ref(), &row).await;
            return match self.apply_analysis(file.id, result).await {
                Ok(ApplyOutcome::Applied | ApplyOutcome::AlreadyAnalyzed) => {
                    let Ok(Some(row)) = media_files::Entity::find_by_id(DbUuid(file.id))
                        .one(self.db.conn())
                        .await
                    else {
                        return file;
                    };
                    match self.playables(vec![row]).await {
                        Ok(mut list) => list.pop().unwrap_or(file),
                        Err(_) => file,
                    }
                }
                Ok(ApplyOutcome::Failed(reason)) => {
                    tracing::warn!(file_id = %file.id, %reason, "Lazy ffprobe analysis failed");
                    file
                }
                Err(error) => {
                    tracing::warn!(file_id = %file.id, %error, "Lazy ffprobe analysis failed");
                    file
                }
            };
        }
        if file.duration.is_some() {
            return file;
        }
        let Some(tools) = tools else { return file };
        let Ok((input, _)) = self.media_input(&file).await else {
            return file;
        };
        let Some(duration) = probe_duration(&tools, &input).await else {
            return file;
        };
        let mut map = match row
            .metadata
            .as_deref()
            .and_then(|t| serde_json::from_str::<Value>(t).ok())
        {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        map.insert("duration".to_owned(), Value::from(duration));
        let now = UtcSeconds::new(self.clock.now());
        let written = media_files::Entity::update_many()
            .col_expr(
                media_files::Column::Metadata,
                Expr::value(Some(Value::Object(map).to_string())),
            )
            .col_expr(media_files::Column::UpdatedAt, Expr::value(now))
            .filter(media_files::Column::Id.eq(row.id))
            .exec(self.db.conn())
            .await;
        if let Err(error) = written {
            tracing::warn!(file_id = %file.id, %error, "Could not store the probed duration");
        }
        PlayableFile {
            duration: Some(duration),
            ..file
        }
    }

    /// `ThumbnailGenerator.get_duration/1`: ffprobe over a local path or a
    /// presigned URL.
    async fn media_input(
        &self,
        file: &PlayableFile,
    ) -> Result<(String, Option<i64>), crate::storage::StorageError> {
        if let Some(local) = file.local_path.clone() {
            return Ok((local.to_string_lossy().into_owned(), None));
        }
        let source = self.file_source(file).await?;
        let input = source.input().await?;
        Ok((input, None))
    }
}

/// `ThumbnailGenerator.get_duration/1`.
async fn probe_duration(tools: &Tools, input: &str) -> Option<f64> {
    let mut args: Vec<OsString> = [
        "-v",
        "error",
        "-show_entries",
        "format=duration",
        "-of",
        "default=noprint_wrappers=1:nokey=1",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    args.push(OsString::from(input));
    let out = tools
        .run(Tool::Ffprobe, &args, FFPROBE_TIMEOUT)
        .await
        .ok()?;
    String::from_utf8_lossy(&out).trim().parse().ok()
}

//! `Mydia.Library.LibraryPathSync.populate_all_media_files/0` and
//! `count_files_needing_fix/0`: the startup safety net that gives legacy
//! `media_files` rows (written before `library_path_id` / `relative_path`
//! existed) their library and path relative to it.

use std::collections::HashMap;

use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, Condition, EntityTrait as _, PaginatorTrait as _,
    QueryFilter as _, Set,
};
use uuid::Uuid;

use crate::Library;
use crate::entities::media_files;
use crate::hooks::LibraryPathData;
use crate::maintenance::dirs;

/// The counts `LibraryPathSync.populate_all_media_files/0` returns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RelativePathStats {
    pub updated: usize,
    pub orphaned: usize,
    pub failed: usize,
    /// Rows that already had both `library_path_id` and `relative_path`.
    pub skipped: usize,
}

impl Library {
    /// Media files whose `library_path_id` or `relative_path` is missing.
    pub async fn count_files_needing_fix(&self) -> Result<u64, crate::LibraryError> {
        let count = media_files::Entity::find()
            .filter(
                Condition::any()
                    .add(media_files::Column::LibraryPathId.is_null())
                    .add(media_files::Column::RelativePath.is_null()),
            )
            .count(self.db.conn())
            .await?;
        Ok(count)
    }

    /// Fills `library_path_id` and `relative_path` on every media file missing
    /// either (`LibraryPathSync.populate_all_media_files/0`). The path is the
    /// row's legacy absolute `path`, else reconstructed from its library and
    /// relative path, else found under a library root; the library is the
    /// longest root that prefixes it. A file outside every configured library
    /// is counted as orphaned and left alone.
    pub async fn populate_relative_paths(&self) -> Result<RelativePathStats, crate::LibraryError> {
        let paths = match &self.paths {
            Some(hook) => hook
                .list()
                .await
                .map_err(crate::LibraryError::LibraryPaths)?,
            None => Vec::new(),
        };
        let already_populated = media_files::Entity::find()
            .filter(media_files::Column::LibraryPathId.is_not_null())
            .filter(media_files::Column::RelativePath.is_not_null())
            .count(self.db.conn())
            .await?;
        if already_populated > 0 {
            tracing::info!(
                already_populated,
                "Skipping files that already have relative paths"
            );
        }
        let mut stats = RelativePathStats {
            skipped: usize::try_from(already_populated).unwrap_or(usize::MAX),
            ..RelativePathStats::default()
        };
        let rows = media_files::Entity::find()
            .filter(
                Condition::any()
                    .add(media_files::Column::LibraryPathId.is_null())
                    .add(media_files::Column::RelativePath.is_null()),
            )
            .all(self.db.conn())
            .await?;
        let now = UtcSeconds::new(self.clock.now());
        let by_id: HashMap<&str, &LibraryPathData> =
            paths.iter().map(|p| (p.id.as_str(), p)).collect();

        for row in rows {
            let Some(path) = self.file_path_for_matching(&row, &paths, &by_id).await else {
                stats.orphaned += 1;
                continue;
            };
            let path = stored(&path);
            let Some(lp) = matching_library_path(&path, &paths) else {
                let file_path = row
                    .path
                    .as_deref()
                    .or(row.relative_path.as_deref())
                    .map_or_else(|| row.id.0.to_string(), str::to_owned);
                tracing::info!(file = %file_path, "Orphaned file (no matching library path)");
                stats.orphaned += 1;
                continue;
            };
            let relative = row.relative_path.clone().unwrap_or_else(|| {
                path.strip_prefix(&stored(&lp.path))
                    .unwrap_or(&path)
                    .trim_start_matches('/')
                    .to_owned()
            });
            let library_path_id = if let Ok(id) = Uuid::parse_str(&lp.id) {
                Some(DbUuid(id))
            } else {
                tracing::warn!("Runtime library path not found in database: {}", lp.path);
                None
            };
            let mut model: media_files::ActiveModel = row.clone().into();
            model.library_path_id = Set(library_path_id);
            model.relative_path = Set(Some(relative));
            model.updated_at = Set(now);
            match model.update(self.db.conn()).await {
                Ok(_) => stats.updated += 1,
                Err(error) => {
                    let file_path = row
                        .path
                        .as_deref()
                        .or(row.relative_path.as_deref())
                        .map_or_else(|| row.id.0.to_string(), str::to_owned);
                    tracing::warn!(
                        file = %file_path,
                        %error,
                        "Failed to update media file relative path"
                    );
                    stats.failed += 1;
                }
            }
        }
        Ok(stats)
    }

    /// `LibraryPathSync.get_file_path_for_matching/2`: the legacy absolute
    /// `path`, else `library root + relative_path`, else the first library
    /// root under which `relative_path` exists on disk.
    async fn file_path_for_matching(
        &self,
        row: &media_files::Model,
        paths: &[LibraryPathData],
        by_id: &HashMap<&str, &LibraryPathData>,
    ) -> Option<String> {
        if let Some(path) = row.path.as_deref().filter(|p| !p.is_empty()) {
            return Some(path.to_owned());
        }
        if let (Some(lp_id), Some(rel)) = (row.library_path_id, row.relative_path.as_deref()) {
            let id = lp_id.0.to_string();
            let lp = by_id.get(id.as_str())?;
            return Some(dirs::join_storage(&lp.path, rel));
        }
        if let Some(rel) = row.relative_path.as_deref() {
            for lp in paths {
                let full = dirs::join_storage(&lp.path, rel);
                if tokio::fs::try_exists(&full).await.unwrap_or(false) {
                    return Some(full);
                }
            }
        }
        None
    }
}

/// A local path with `/` separators, so roots and legacy paths saved with
/// native Windows separators compare (the identity on Unix and for `s3://`).
fn stored(path: &str) -> String {
    mydia_core::paths::to_stored(std::path::Path::new(path))
}

/// `LibraryPathSync.find_matching_library_path/2`: longest root that is a
/// prefix of `path`.
fn matching_library_path<'a>(
    path: &str,
    paths: &'a [LibraryPathData],
) -> Option<&'a LibraryPathData> {
    paths
        .iter()
        .filter(|lp| path.starts_with(&stored(&lp.path)))
        .max_by_key(|lp| lp.path.chars().count())
}

//! Where the library's storage goes, for the Home Storage tile (Elixir
//! `Mydia.Library.StorageSummary`).
//!
//! [`Library::storage_breakdown`] sums the non-trashed media files by the
//! type of the library path they live in. [`Library::storage_capacity`]
//! measures the volumes the local library paths sit on, all or nothing: one
//! unmeasurable volume, or any S3 path, makes it unknown, because a partial
//! total would understate the disk and overstate the percentage used.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _};
use serde::Serialize;
use tokio::process::Command;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::media_files;
use crate::{Library, LibraryError};

/// Each volume gets this long to answer: `df` on a hung network mount blocks
/// forever and the tile would wait with it.
const STAT_TIMEOUT: Duration = Duration::from_secs(5);

/// Bytes used by non-trashed media files, by library type.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryStorageBreakdown)]
pub struct StorageBreakdown {
    /// `movies` libraries.
    pub movies: u64,
    /// `series` libraries.
    pub tv: u64,
    /// `mixed` libraries.
    pub other: u64,
    pub total: u64,
}

/// Total and free bytes across the distinct volumes holding the local
/// library paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryStorageCapacity)]
pub struct StorageCapacity {
    pub total: u64,
    pub free: u64,
}

/// The Storage tile's data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryStorage)]
pub struct Storage {
    pub breakdown: StorageBreakdown,
    /// `null` when unknown: no library paths, an S3 path, or a volume that
    /// could not be measured.
    pub capacity: Option<StorageCapacity>,
}

/// One `df` answer: the filesystem and mount identify the volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Volume {
    pub(crate) source: String,
    pub(crate) mount: String,
    pub(crate) total: u64,
    pub(crate) free: u64,
}

/// Parses `df -Pk <path>` output (`Filesystem 1024-blocks Used Available
/// Capacity Mounted on`, then one data row).
pub(crate) fn parse_df(out: &str) -> Option<Volume> {
    let line = out.lines().nth(1)?;
    let cols: Vec<&str> = line.split_whitespace().collect();
    if cols.len() < 6 {
        return None;
    }
    let kib = |s: &str| s.parse::<u64>().ok().map(|n| n.saturating_mul(1024));
    Some(Volume {
        source: cols[0].to_owned(),
        total: kib(cols[1])?,
        free: kib(cols[3])?,
        mount: cols[5..].join(" "),
    })
}

async fn stat(path: &str) -> Option<Volume> {
    let run = Command::new("df")
        .args(["-Pk", "--", path])
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(STAT_TIMEOUT, run).await.ok()?.ok()?;
    if !out.status.success() {
        return None;
    }
    parse_df(&String::from_utf8_lossy(&out.stdout))
}

/// Sums distinct volumes; `None` if any path was unmeasurable.
pub(crate) fn sum_volumes(stats: Vec<Option<Volume>>) -> Option<StorageCapacity> {
    let mut seen = HashSet::new();
    let (mut total, mut free) = (0u64, 0u64);
    for volume in stats {
        let v = volume?;
        if seen.insert((v.source.clone(), v.mount.clone())) {
            total = total.saturating_add(v.total);
            free = free.saturating_add(v.free);
        }
    }
    Some(StorageCapacity { total, free })
}

impl Library {
    /// The enabled library paths: id (stored ones only) to library type.
    async fn enabled_paths(&self) -> Result<Vec<crate::hooks::LibraryPathData>, LibraryError> {
        match &self.paths {
            Some(paths) => paths.list().await.map_err(LibraryError::LibraryPaths),
            None => Ok(Vec::new()),
        }
    }

    /// Bytes used by non-trashed media files by library type
    /// (`StorageSummary.breakdown/0`). Disabled paths are left out: a removed
    /// library keeps its file rows, and counting them against volumes that no
    /// longer include theirs could push usage past the measured capacity.
    pub async fn storage_breakdown(&self) -> Result<StorageBreakdown, LibraryError> {
        let kinds: HashMap<Uuid, String> = self
            .enabled_paths()
            .await?
            .into_iter()
            .filter_map(|p| Uuid::parse_str(&p.id).ok().map(|id| (id, p.r#type)))
            .collect();
        let rows: Vec<(Option<mydia_db::types::DbUuid>, Option<i64>)> = media_files::Entity::find()
            .select_only()
            .column(media_files::Column::LibraryPathId)
            .column(media_files::Column::Size)
            .filter(media_files::Column::TrashedAt.is_null())
            .filter(media_files::Column::LibraryPathId.is_not_null())
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let mut out = StorageBreakdown::default();
        for (path, size) in rows {
            let Some(kind) = path.and_then(|p| kinds.get(&p.0)) else {
                continue;
            };
            let bytes = u64::try_from(size.unwrap_or(0)).unwrap_or(0);
            match kind.as_str() {
                "movies" => out.movies += bytes,
                "series" => out.tv += bytes,
                _ => out.other += bytes,
            }
        }
        out.total = out.movies + out.tv + out.other;
        Ok(out)
    }

    /// Total and free bytes across the volumes holding the local library
    /// paths, or `None` when there are none, any is on S3, or any cannot be
    /// measured (`StorageSummary.capacity/3`).
    pub async fn storage_capacity(&self) -> Result<Option<StorageCapacity>, LibraryError> {
        let roots: Vec<String> = self
            .enabled_paths()
            .await?
            .into_iter()
            .map(|p| p.path)
            .collect();
        if roots.is_empty() || roots.iter().any(|r| r.starts_with("s3://")) {
            return Ok(None);
        }
        // Every volume at once: the timeout applies per `df`.
        let stats = futures::future::join_all(roots.iter().map(|r| stat(r))).await;
        Ok(sum_volumes(stats))
    }

    /// The Home Storage tile.
    pub async fn storage_summary(&self) -> Result<Storage, LibraryError> {
        Ok(Storage {
            breakdown: self.storage_breakdown().await?,
            capacity: self.storage_capacity().await?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DF: &str = "Filesystem     1024-blocks      Used Available Capacity Mounted on\n/dev/sda1        1000000    400000    600000      40% /mnt/media disk\n";

    #[test]
    fn parses_a_df_row_in_bytes() {
        let v = parse_df(DF).unwrap();
        assert_eq!(v.source, "/dev/sda1");
        assert_eq!(v.mount, "/mnt/media disk");
        assert_eq!(v.total, 1_000_000 * 1024);
        assert_eq!(v.free, 600_000 * 1024);
    }

    #[test]
    fn rejects_malformed_df_output() {
        assert!(parse_df("").is_none());
        assert!(parse_df("Filesystem\n/dev/sda1 1 2").is_none());
    }

    #[test]
    fn sums_distinct_volumes_and_fails_whole_on_one_unknown() {
        let a = parse_df(DF);
        let b = parse_df(DF);
        let sum = sum_volumes(vec![a.clone(), b]).unwrap();
        assert_eq!(sum.total, 1_000_000 * 1024);
        assert!(sum_volumes(vec![a, None]).is_none());
    }
}

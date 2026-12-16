//! Port of `Mydia.Library.SegmentDetection.FingerprintCache`: both windows'
//! fingerprints in one JSON blob stored as `GeneratedMedia` content type
//! `:fingerprint` (`<base>/fingerprints/xx/yy/<md5>.fpr`), its checksum in
//! `media_files.fingerprint_blob`. Every failure is a miss. The checksum is
//! re-read from the row on each call, as Elixir does, so entries written
//! earlier in the same run are seen.

use std::path::{Path, PathBuf};

use md5::{Digest as _, Md5};
use mydia_db::Db;
use mydia_db::types::DbUuid;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::fingerprint::FpResult;
use crate::entities::media_files;

/// `GeneratedMedia.build_path(:fingerprint, checksum)`; `None` for a
/// checksum that is not a plain hex-like name.
#[must_use]
pub fn blob_path(base: &Path, checksum: &str) -> Option<PathBuf> {
    if checksum.len() < 4 || !checksum.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    Some(
        base.join("fingerprints")
            .join(&checksum[0..2])
            .join(&checksum[2..4])
            .join(format!("{checksum}.fpr")),
    )
}

fn read(base: &Path, checksum: &str) -> Map<String, Value> {
    blob_path(base, checksum)
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default()
}

/// The cache over one database and generated-media base.
#[derive(Clone)]
pub struct Cache {
    pub db: Db,
    pub base: PathBuf,
}

impl Cache {
    async fn payload(&self, file: Uuid) -> Map<String, Value> {
        let checksum: Option<Option<String>> = media_files::Entity::find_by_id(DbUuid(file))
            .select_only()
            .column(media_files::Column::FingerprintBlob)
            .into_tuple()
            .one(self.db.conn())
            .await
            .ok()
            .flatten();
        checksum
            .flatten()
            .map_or_else(Map::new, |c| read(&self.base, &c))
    }

    /// The cached fingerprint of `kind` (`window_start_ms` 0: the caller
    /// sets it), or `None`.
    pub async fn fetch(&self, file: Uuid, kind: &str) -> Option<FpResult> {
        let entry = self.payload(file).await.remove(kind)?;
        let hashes = entry
            .get("hashes")?
            .as_array()?
            .iter()
            .map(|h| h.as_u64().and_then(|h| u32::try_from(h).ok()))
            .collect::<Option<Vec<u32>>>()?;
        let frame_ms = entry.get("frame_ms")?.as_f64()?;
        Some(FpResult {
            hashes,
            frame_ms,
            window_start_ms: 0,
        })
    }

    /// Merges `result` under `kind` into the blob and points the row at it.
    pub async fn put(&self, file: Uuid, kind: &str, result: &FpResult) {
        let mut payload = self.payload(file).await;
        payload.insert(
            kind.to_owned(),
            json!({"hashes": result.hashes, "frame_ms": result.frame_ms}),
        );
        let Ok(encoded) = serde_json::to_vec(&Value::Object(payload)) else {
            return;
        };
        let checksum =
            Md5::digest(&encoded)
                .iter()
                .fold(String::with_capacity(32), |mut out, b| {
                    use std::fmt::Write as _;
                    let _ = write!(out, "{b:02x}");
                    out
                });
        let Some(path) = blob_path(&self.base, &checksum) else {
            return;
        };
        let stored = async {
            if let Some(dir) = path.parent() {
                tokio::fs::create_dir_all(dir).await?;
            }
            tokio::fs::write(&path, &encoded).await
        }
        .await;
        if let Err(e) = stored {
            tracing::debug!(file_id = %file, error = %e, "Could not cache fingerprint");
            return;
        }
        let _ = media_files::Entity::update_many()
            .col_expr(media_files::Column::FingerprintBlob, Expr::value(checksum))
            .filter(media_files::Column::Id.eq(DbUuid(file)))
            .exec(self.db.conn())
            .await;
    }
}

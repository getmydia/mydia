//! Poster candidates from the library folder(s) of a media item
//! (`Mydia.Media.Posters` candidate listing/reading and `PosterStore` format detection).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use mydia_core::auth::Principal;
use mydia_db::types::DbUuid;
use regex::Regex;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _};
use uuid::Uuid;

use crate::entities::{episodes, media_files};
use crate::storage::{Location, StorageErrorKind};
use crate::{Library, LibraryError};

const MAX_CANDIDATE_BYTES: u64 = 10_000_000;
const PREFERRED_NAMES: [&str; 3] = ["poster", "folder", "cover"];

#[allow(clippy::expect_used, reason = "static pattern, exercised by tests")]
static SEASON_DIR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:(?:season|series|staffel|saison)[\s._-]*\d+|specials|s\d+)$")
        .expect("static pattern")
});

/// An image file in a media item's folder that can be chosen as its poster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PosterCandidate {
    pub library_path_id: Uuid,
    pub relative_path: String,
    pub name: String,
    pub size: u64,
}

/// Result of reading a poster candidate's bytes (`read_poster_candidate`).
#[derive(Debug, thiserror::Error)]
pub enum PosterReadError {
    #[error("forbidden")]
    Forbidden,
    #[error("not found")]
    NotFound,
    #[error("too large")]
    TooLarge,
}

/// Detects JPEG, PNG or WebP by magic bytes (`PosterStore.detect_format/1`).
pub fn detect_image_content_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

fn is_image_ext(name: &str) -> bool {
    matches!(
        Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("jpg" | "jpeg" | "png" | "webp")
    )
}

fn dirname_rel(path: &str) -> Option<String> {
    let trimmed = path.trim_start_matches('/');
    let (dir, _file) = trimmed.rsplit_once('/')?;
    if dir.is_empty() || dir == "." {
        None
    } else {
        Some(dir.to_owned())
    }
}

fn adjust_show_dir(dir: &str) -> Option<String> {
    let base = dir.rsplit('/').next().unwrap_or(dir);
    if SEASON_DIR.is_match(base) {
        let (parent, _) = dir.rsplit_once('/')?;
        if parent.is_empty() || parent == "." {
            None
        } else {
            Some(parent.to_owned())
        }
    } else {
        Some(dir.to_owned())
    }
}

fn sort_key(c: &PosterCandidate) -> (usize, String) {
    let stem = Path::new(&c.name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let rank = PREFERRED_NAMES
        .iter()
        .position(|p| *p == stem)
        .unwrap_or(PREFERRED_NAMES.len());
    (rank, c.name.to_ascii_lowercase())
}

impl Library {
    /// Image files (`.jpg .jpeg .png .webp`) sitting directly in the folder(s)
    /// of a media item's untrashed files (`Posters.list_library_poster_candidates/1`).
    pub async fn list_library_poster_candidates(
        &self,
        p: &Principal,
        item_id: Uuid,
    ) -> Result<Vec<PosterCandidate>, LibraryError> {
        let item = self.visible_item(p, item_id).await?;
        let is_show = item.r#type == "tv_show";
        let rows = self.candidate_file_rows(item_id, is_show).await?;
        let (folders, lp_ids) = collect_candidate_folders(rows, is_show);
        if folders.is_empty() {
            return Ok(Vec::new());
        }

        let ids_vec: Vec<Uuid> = lp_ids.into_iter().collect();
        let roots: HashMap<Uuid, String> = self.library_roots(&ids_vec).await?;
        let storage = self.storage();
        let mut candidate_seen: HashSet<(Uuid, String)> = HashSet::new();
        let mut out: Vec<PosterCandidate> = Vec::new();

        for (lp_id, dir) in folders {
            let Some(root) = roots.get(&lp_id) else {
                continue;
            };
            collect_folder_candidates(&storage, lp_id, root, &dir, &mut candidate_seen, &mut out)
                .await;
        }

        out.sort_by_key(sort_key);
        Ok(out)
    }

    async fn candidate_file_rows(
        &self,
        item_id: Uuid,
        is_show: bool,
    ) -> Result<Vec<(Option<DbUuid>, Option<String>)>, LibraryError> {
        if is_show {
            let ep_ids: Vec<DbUuid> = episodes::Entity::find()
                .select_only()
                .column(episodes::Column::Id)
                .filter(episodes::Column::MediaItemId.eq(DbUuid(item_id)))
                .into_tuple()
                .all(self.db.conn())
                .await?;
            if ep_ids.is_empty() {
                return Ok(Vec::new());
            }
            Ok(media_files::Entity::find()
                .select_only()
                .column(media_files::Column::LibraryPathId)
                .column(media_files::Column::RelativePath)
                .filter(media_files::Column::EpisodeId.is_in(ep_ids))
                .filter(media_files::Column::TrashedAt.is_null())
                .into_tuple()
                .all(self.db.conn())
                .await?)
        } else {
            Ok(media_files::Entity::find()
                .select_only()
                .column(media_files::Column::LibraryPathId)
                .column(media_files::Column::RelativePath)
                .filter(media_files::Column::MediaItemId.eq(DbUuid(item_id)))
                .filter(media_files::Column::TrashedAt.is_null())
                .into_tuple()
                .all(self.db.conn())
                .await?)
        }
    }

    /// Reads an exact listed poster candidate's bytes and detects its content type
    /// (`Posters.read_candidate/3` + `PosterCandidateController.show/2`).
    pub async fn read_poster_candidate(
        &self,
        p: &Principal,
        item_id: Uuid,
        library_path_id: Uuid,
        relative_path: &str,
    ) -> Result<(Vec<u8>, &'static str), PosterReadError> {
        if !p.can_edit_media() {
            return Err(PosterReadError::Forbidden);
        }
        let candidates = self
            .list_library_poster_candidates(p, item_id)
            .await
            .map_err(|_| PosterReadError::NotFound)?;
        let candidate = candidates
            .into_iter()
            .find(|c| c.library_path_id == library_path_id && c.relative_path == relative_path)
            .ok_or(PosterReadError::NotFound)?;
        if candidate.size > MAX_CANDIDATE_BYTES {
            return Err(PosterReadError::TooLarge);
        }
        let roots = self
            .library_roots(&[library_path_id])
            .await
            .map_err(|_| PosterReadError::NotFound)?;
        let root = roots
            .get(&library_path_id)
            .ok_or(PosterReadError::NotFound)?;
        let source = self
            .storage()
            .source(root, &candidate.relative_path)
            .await
            .map_err(|_| PosterReadError::NotFound)?;
        let bytes = source
            .read_range(0, candidate.size)
            .await
            .map_err(|_| PosterReadError::NotFound)?;
        let content_type = detect_image_content_type(&bytes).ok_or(PosterReadError::NotFound)?;
        Ok((bytes, content_type))
    }
}

fn collect_candidate_folders(
    rows: Vec<(Option<DbUuid>, Option<String>)>,
    is_show: bool,
) -> (Vec<(Uuid, String)>, HashSet<Uuid>) {
    let mut folder_seen: HashSet<(Uuid, String)> = HashSet::new();
    let mut folders: Vec<(Uuid, String)> = Vec::new();
    let mut lp_ids: HashSet<Uuid> = HashSet::new();
    for (lp_id, rel) in rows {
        let (Some(lp_id), Some(rel)) = (lp_id, rel) else {
            continue;
        };
        let Some(dir) = dirname_rel(&rel) else {
            continue;
        };
        let dir = if is_show {
            let Some(adjusted) = adjust_show_dir(&dir) else {
                continue;
            };
            adjusted
        } else {
            dir
        };
        if folder_seen.insert((lp_id.0, dir.clone())) {
            lp_ids.insert(lp_id.0);
            folders.push((lp_id.0, dir));
        }
    }
    (folders, lp_ids)
}

async fn collect_folder_candidates(
    storage: &crate::storage::Storage,
    lp_id: Uuid,
    root: &str,
    dir: &str,
    candidate_seen: &mut HashSet<(Uuid, String)>,
    out: &mut Vec<PosterCandidate>,
) {
    let loc = match storage.location(root).await {
        Ok(loc) => loc,
        Err(error) => {
            tracing::warn!(%lp_id, %error, "Poster candidates: could not resolve library location");
            return;
        }
    };
    let child = loc.child(dir);
    let entries = match child.list_dir().await {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind != StorageErrorKind::NotFound {
                tracing::warn!(%dir, %error, "Poster candidates: could not list folder");
            }
            return;
        }
    };

    for entry in entries {
        let name = entry.relative_path;
        if name.contains('/') || entry.size == 0 || !is_image_ext(&name) {
            continue;
        }
        if let Location::Local {
            root: ref child_root,
        } = child
        {
            let is_real_file = tokio::fs::symlink_metadata(Path::new(child_root).join(&name))
                .await
                .is_ok_and(|m| m.file_type().is_file());
            if !is_real_file {
                continue;
            }
        }
        let rel_path = format!("{dir}/{name}");
        if candidate_seen.insert((lp_id, rel_path.clone())) {
            out.push(PosterCandidate {
                library_path_id: lp_id,
                relative_path: rel_path,
                name,
                size: entry.size,
            });
        }
    }
}

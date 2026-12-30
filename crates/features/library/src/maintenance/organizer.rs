//! Category-based file organization and shared file placement
//! (`Mydia.Library.FileOrganizer`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use mydia_db::types::{DbUuid, UtcSeconds};
use regex::Regex;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, Set,
};
use uuid::Uuid;

use super::dirs;
use crate::duplicates::by_chunks;
use crate::entities::{episodes, media_files, media_items};
use crate::hooks::LibraryPathData;
use crate::storage::{self, Storage, StorageErrorKind, is_s3_path};
use crate::{Library, LibraryError};

#[expect(clippy::expect_used, reason = "static regex patterns")]
static INVALID_FOLDER_CHARS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[<>:"/\\|?*]"#).expect("invalid folder chars regex"));
#[expect(clippy::expect_used, reason = "static regex patterns")]
static MULTI_SPACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").expect("multi-space regex"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackMode {
    Move,
    Copy,
}

#[derive(Debug, Clone, Copy)]
pub struct PlaceOpts<'a> {
    pub use_hardlinks: bool,
    pub fallback: FallbackMode,
    pub remove_source_after_hardlink: bool,
    pub confine_to: Option<&'a str>,
    pub expected_size: Option<u64>,
}

impl Default for PlaceOpts<'_> {
    fn default() -> Self {
        Self {
            use_hardlinks: true,
            fallback: FallbackMode::Copy,
            remove_source_after_hardlink: false,
            confine_to: None,
            expected_size: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacedKind {
    Hardlink,
    Move,
    Copy,
    Skip,
    Exists,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrganizeOpts {
    pub dry_run: bool,
    pub use_hardlinks: bool,
    pub force_move: bool,
}

impl Default for OrganizeOpts {
    fn default() -> Self {
        Self {
            dry_run: false,
            use_hardlinks: true,
            force_move: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrganizeAction {
    Move,
    Copy,
    Hardlink,
    Skip,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrganizeDetail {
    pub source: Option<String>,
    pub destination: Option<String>,
    pub action: OrganizeAction,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReorganizeSummary {
    pub total: usize,
    pub moved: usize,
    pub skipped: usize,
    pub errors: usize,
    pub details: Vec<OrganizeDetail>,
}

/// Sanitizes a media title for a folder name (`FileOrganizer.sanitize_filename/1`).
pub fn sanitize_folder_name(name: &str) -> String {
    let s = INVALID_FOLDER_CHARS.replace_all(name, "");
    let s = MULTI_SPACE.replace_all(&s, " ");
    plain_name(s.trim())
}

/// `name`, unless it is `.` or `..`: as a folder that is not a name but a
/// place, and a title of `..` would file its media outside the library.
pub(crate) fn plain_name(name: &str) -> String {
    if matches!(name, "." | "..") {
        name.replace('.', "_")
    } else {
        name.to_owned()
    }
}

/// Builds the folder name for an item (`FileOrganizer.build_media_folder/1`).
pub fn build_media_folder(item: &media_items::Model) -> String {
    let raw = if item.r#type == "movie" {
        if let Some(y) = item.year {
            format!("{} ({y})", item.title)
        } else {
            item.title.clone()
        }
    } else {
        item.title.clone()
    };
    let s = sanitize_folder_name(&raw);
    if s.is_empty() {
        "Unknown".to_owned()
    } else {
        s
    }
}

/// `LibraryPath.resolve_category_path/3` + `FileOrganizer.destination_path/2`.
pub fn destination_path(
    item: &media_items::Model,
    lp: &LibraryPathData,
    category_paths: &BTreeMap<String, String>,
) -> String {
    let folder = build_media_folder(item);
    let subpath = if lp.auto_organize {
        item.category
            .as_deref()
            .and_then(|cat| category_paths.get(cat))
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    match subpath {
        Some(sub) => dirs::join_storage(&dirs::join_storage(&lp.path, sub), &folder),
        None => dirs::join_storage(&lp.path, &folder),
    }
}

/// Whether two local paths refer to the same file (`FileMove.same_file?/2`).
pub async fn same_file(a: &str, b: &str) -> bool {
    let (a, b) = (
        mydia_core::paths::to_native(a),
        mydia_core::paths::to_native(b),
    );
    tokio::task::spawn_blocking(move || crate::fs_identity::same_file(&a, &b))
        .await
        .unwrap_or(false)
}

/// Places a file at `dest` from `source` (`FileOrganizer.place_file/3`).
pub async fn place_file(
    storage: &Storage,
    source: &str,
    dest: &str,
    opts: PlaceOpts<'_>,
) -> Result<PlacedKind, String> {
    dirs::confine(dest, opts.confine_to)?;
    if source == dest {
        return Ok(PlacedKind::Skip);
    }
    if is_s3_path(dest) || is_s3_path(source) {
        return place_via_storage(storage, source, dest, opts).await;
    }

    if let Some(expected_size) = opts.expected_size
        && tokio::fs::try_exists(dest).await.unwrap_or(false)
    {
        let dest_size = tokio::fs::metadata(dest).await.ok().map(|m| m.len());
        if dest_size == Some(expected_size) {
            return Ok(PlacedKind::Exists);
        }
        if !tokio::fs::try_exists(source).await.unwrap_or(false) {
            return Err(format!("size_mismatch_no_source:{dest}"));
        }
        tokio::fs::remove_file(dest)
            .await
            .map_err(|e| format!("rm_failed:{dest}:{e}"))?;
    }

    do_place_local(source, dest, opts).await
}

async fn place_via_storage(
    storage: &Storage,
    source: &str,
    dest: &str,
    opts: PlaceOpts<'_>,
) -> Result<PlacedKind, String> {
    let from = storage.at(source).await.map_err(|e| e.to_string())?;
    let to = storage.at(dest).await.map_err(|e| e.to_string())?;
    let s3_dest = is_s3_path(dest);
    let dest_stat = to.stat().await;
    match (opts.expected_size, dest_stat) {
        (Some(expected), Ok(entry)) if entry.size == expected => Ok(PlacedKind::Exists),
        (_, Ok(_)) if s3_dest => Err(format!("destination_exists:{dest}")),
        (Some(_), Ok(_)) => {
            if from.stat().await.is_ok() {
                transfer(&from, &to, opts).await
            } else {
                Err(format!("size_mismatch_no_source:{dest}"))
            }
        }
        (_, Err(err)) if err.kind == StorageErrorKind::NotFound => transfer(&from, &to, opts).await,
        (_, Err(err)) => Err(err.to_string()),
        (None, Ok(_)) => transfer(&from, &to, opts).await,
    }
}

async fn transfer(
    from: &storage::Source,
    to: &storage::Source,
    opts: PlaceOpts<'_>,
) -> Result<PlacedKind, String> {
    let move_file = opts.fallback == FallbackMode::Move || opts.remove_source_after_hardlink;
    if move_file {
        storage::rename(from, to).await.map_err(|e| e.to_string())?;
        Ok(PlacedKind::Move)
    } else {
        storage::copy(from, to).await.map_err(|e| e.to_string())?;
        Ok(PlacedKind::Copy)
    }
}

async fn do_place_local(
    source: &str,
    dest: &str,
    opts: PlaceOpts<'_>,
) -> Result<PlacedKind, String> {
    let dest_path = Path::new(dest);
    if let Some(parent) = dest_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("mkdir_failed:{e}"))?;
    }
    if opts.use_hardlinks && same_filesystem(source, dest).await {
        match tokio::fs::hard_link(source, dest).await {
            Ok(()) => {
                if opts.remove_source_after_hardlink {
                    tokio::fs::remove_file(source)
                        .await
                        .map_err(|e| format!("source_rm_failed:{source}:{e}"))?;
                }
                return Ok(PlacedKind::Hardlink);
            }
            // Two mounts of one filesystem pass the check above and still
            // refuse a link. With downloads and library mounted apart, that is
            // every import.
            Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {
                tracing::info!(
                    source,
                    dest,
                    "Hardlink not possible across mounts, falling back"
                );
            }
            Err(error) => {
                tracing::warn!(source, dest, %error, "Hardlink failed, falling back");
            }
        }
    }
    match opts.fallback {
        FallbackMode::Move => do_move_local(source, dest).await,
        FallbackMode::Copy => {
            atomic_copy_local(source, dest).await?;
            Ok(PlacedKind::Copy)
        }
    }
}

async fn do_move_local(source: &str, dest: &str) -> Result<PlacedKind, String> {
    if tokio::fs::rename(source, dest).await.is_ok() {
        Ok(PlacedKind::Move)
    } else {
        atomic_copy_local(source, dest).await?;
        tokio::fs::remove_file(source)
            .await
            .map_err(|e| format!("cross_device_rm_failed:{e}"))?;
        Ok(PlacedKind::Move)
    }
}

/// `FileOrganizer.partial_path/1`: the deterministic hidden sibling a copy is
/// assembled in: `Path.dirname(dest) <> "/.mydia-partial-" <> phash2(dest)`.
pub(crate) fn partial_path(dest: &str) -> std::path::PathBuf {
    let dest_path = Path::new(dest);
    let dir = dest_path.parent().unwrap_or_else(|| Path::new("."));
    dir.join(format!(".mydia-partial-{}", phash2(dest.as_bytes())))
}

/// Erlang's `:erlang.phash2/1` over a binary (range 2^27), the `block_hash`
/// lookup2 mix from `erts`' `utils.c`. Only needed to name partial files the
/// way Elixir does.
fn phash2(bytes: &[u8]) -> u32 {
    const HCONST: u32 = 0x9e37_79b9;
    fn mix(mut a: u32, mut b: u32, mut c: u32) -> (u32, u32, u32) {
        a = a.wrapping_sub(b).wrapping_sub(c) ^ (c >> 13);
        b = b.wrapping_sub(c).wrapping_sub(a) ^ (a << 8);
        c = c.wrapping_sub(a).wrapping_sub(b) ^ (b >> 13);
        a = a.wrapping_sub(b).wrapping_sub(c) ^ (c >> 12);
        b = b.wrapping_sub(c).wrapping_sub(a) ^ (a << 16);
        c = c.wrapping_sub(a).wrapping_sub(b) ^ (b >> 5);
        a = a.wrapping_sub(b).wrapping_sub(c) ^ (c >> 3);
        b = b.wrapping_sub(c).wrapping_sub(a) ^ (a << 10);
        c = c.wrapping_sub(a).wrapping_sub(b) ^ (b >> 15);
        (a, b, c)
    }
    fn word(bytes: &[u8]) -> u32 {
        bytes
            .iter()
            .rev()
            .fold(0u32, |acc, byte| (acc << 8) | u32::from(*byte))
    }
    let konst = HCONST.wrapping_mul(13);
    let (mut a, mut b, mut c) = (HCONST, HCONST, konst);
    let mut chunks = bytes.chunks_exact(12);
    for chunk in &mut chunks {
        a = a.wrapping_add(word(&chunk[0..4]));
        b = b.wrapping_add(word(&chunk[4..8]));
        c = c.wrapping_add(word(&chunk[8..12]));
        (a, b, c) = mix(a, b, c);
    }
    let rest = chunks.remainder();
    c = c.wrapping_add(u32::try_from(bytes.len()).unwrap_or(u32::MAX));
    a = a.wrapping_add(word(&rest[..rest.len().min(4)]));
    if rest.len() > 4 {
        b = b.wrapping_add(word(&rest[4..rest.len().min(8)]));
    }
    if rest.len() > 8 {
        c = c.wrapping_add(word(&rest[8..]) << 8);
    }
    mix(a, b, c).2 & 0x07ff_ffff
}

async fn atomic_copy_local(source: &str, dest: &str) -> Result<(), String> {
    let dest_path = Path::new(dest);
    let tmp = partial_path(dest);
    let _ = tokio::fs::remove_file(&tmp).await;
    let result: Result<(), String> = async {
        storage::copy_contents(Path::new(source), &tmp)
            .await
            .map_err(|e| format!("copy_failed:{e}"))?;
        let src_len = tokio::fs::metadata(source)
            .await
            .map_err(|e| format!("stat_source:{e}"))?
            .len();
        let tmp_len = tokio::fs::metadata(&tmp)
            .await
            .map_err(|e| format!("stat_tmp:{e}"))?
            .len();
        if src_len != tmp_len {
            return Err("copy_size_mismatch".to_owned());
        }
        if tokio::fs::hard_link(&tmp, dest_path).await.is_ok() {
            let _ = tokio::fs::remove_file(&tmp).await;
        } else {
            tokio::fs::rename(&tmp, dest_path)
                .await
                .map_err(|e| format!("publish_failed:{e}"))?;
        }
        Ok(())
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    result
}

/// Whether `source` and the directory `dest` goes into share a filesystem.
async fn same_filesystem(source: &str, dest: &str) -> bool {
    let Some(parent) = Path::new(dest).parent() else {
        return false;
    };
    let (source, parent) = (mydia_core::paths::to_native(source), parent.to_owned());
    tokio::task::spawn_blocking(move || crate::fs_identity::same_volume(&source, &parent))
        .await
        .unwrap_or(false)
}

type FileOwners = (
    HashMap<Uuid, media_items::Model>,
    HashMap<Uuid, episodes::Model>,
);

impl Library {
    /// Reorganizes every file in `lp` according to category paths
    /// (`FileOrganizer.reorganize_library/2`).
    pub async fn reorganize_library(
        &self,
        lp: &LibraryPathData,
        opts: OrganizeOpts,
    ) -> Result<ReorganizeSummary, LibraryError> {
        let Ok(lp_uuid) = Uuid::parse_str(&lp.id) else {
            return Ok(ReorganizeSummary::default());
        };
        let category_paths = match &self.paths {
            Some(paths) => paths
                .category_paths(&lp.id)
                .await
                .map_err(LibraryError::LibraryPaths)?,
            None => BTreeMap::new(),
        };
        let files = media_files::Entity::find()
            .filter(media_files::Column::LibraryPathId.eq(DbUuid(lp_uuid)))
            .filter(media_files::Column::TrashedAt.is_null())
            .all(self.db.conn())
            .await?;

        let (items_map, eps_map) = self.load_file_owners(&files).await?;
        let mut summary = ReorganizeSummary::default();
        let mut taken = HashSet::new();

        for mf in files {
            let item = mf
                .media_item_id
                .and_then(|id| items_map.get(&id.0))
                .or_else(|| {
                    mf.episode_id
                        .and_then(|eid| eps_map.get(&eid.0))
                        .and_then(|ep| items_map.get(&ep.media_item_id.0))
                });
            let detail = self
                .organize_one(&mf, item, lp, &category_paths, &opts, &mut taken)
                .await;
            summary.total += 1;
            match detail.action {
                OrganizeAction::Skip => summary.skipped += 1,
                OrganizeAction::Move | OrganizeAction::Hardlink | OrganizeAction::Copy => {
                    summary.moved += 1;
                }
                OrganizeAction::Error => summary.errors += 1,
            }
            summary.details.push(detail);
        }

        Ok(summary)
    }

    /// The items and episodes `files` belong to, by id.
    pub(super) async fn load_file_owners(
        &self,
        files: &[media_files::Model],
    ) -> Result<FileOwners, LibraryError> {
        let conn = self.db.conn();
        let episode_ids: BTreeSet<Uuid> = files
            .iter()
            .filter_map(|f| f.episode_id.map(|id| id.0))
            .collect();
        let episodes: HashMap<Uuid, episodes::Model> =
            by_chunks(&episode_ids.into_iter().collect::<Vec<_>>(), |chunk| {
                episodes::Entity::find()
                    .filter(episodes::Column::Id.is_in(chunk))
                    .all(conn)
            })
            .await?
            .into_iter()
            .map(|e| (e.id.0, e))
            .collect();
        let item_ids: BTreeSet<Uuid> = files
            .iter()
            .filter_map(|f| f.media_item_id.map(|id| id.0))
            .chain(episodes.values().map(|e| e.media_item_id.0))
            .collect();
        let items = by_chunks(&item_ids.into_iter().collect::<Vec<_>>(), |chunk| {
            media_items::Entity::find()
                .filter(media_items::Column::Id.is_in(chunk))
                .all(conn)
        })
        .await?
        .into_iter()
        .map(|i| (i.id.0, i))
        .collect();
        Ok((items, episodes))
    }

    async fn organize_one(
        &self,
        mf: &media_files::Model,
        item: Option<&media_items::Model>,
        lp: &LibraryPathData,
        category_paths: &BTreeMap<String, String>,
        opts: &OrganizeOpts,
        taken: &mut HashSet<String>,
    ) -> OrganizeDetail {
        let Some(item) = item else {
            return error_detail(None, None, "no_media_item");
        };
        let Some(rel) = mf.relative_path.as_deref() else {
            return error_detail(None, None, "no_source_path");
        };
        let source_path = dirs::join_storage(&lp.path, rel);
        let filename = Path::new(rel)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(rel);
        let dest_folder = destination_path(item, lp, category_paths);
        let dest_path = dirs::join_storage(&dest_folder, filename);

        if source_path == dest_path {
            return OrganizeDetail {
                source: Some(source_path),
                destination: Some(dest_path),
                action: OrganizeAction::Skip,
                reason: Some("already in correct location".to_owned()),
            };
        }
        // Elixir's move silently replaces another file already at the
        // destination; that file is somebody's media, so it is refused here.
        if !taken.insert(dest_path.clone()) || occupied(&source_path, &dest_path).await {
            return error_detail(Some(source_path), Some(dest_path), "destination exists");
        }
        if opts.dry_run {
            return OrganizeDetail {
                source: Some(source_path),
                destination: Some(dest_path),
                action: OrganizeAction::Move,
                reason: None,
            };
        }
        let storage = self.storage();
        let place_opts = PlaceOpts {
            use_hardlinks: opts.use_hardlinks,
            fallback: if opts.force_move {
                FallbackMode::Move
            } else {
                FallbackMode::Copy
            },
            remove_source_after_hardlink: true,
            confine_to: Some(&lp.path),
            expected_size: None,
        };
        let placed = match place_file(&storage, &source_path, &dest_path, place_opts).await {
            Ok(p) => p,
            Err(e) => {
                return error_detail(
                    Some(source_path),
                    Some(dest_path),
                    &format!("file operation failed: {e}"),
                );
            }
        };
        let new_rel = dirs::relative_to(&dest_path, &lp.path);
        let mut active = mf.clone().into_active_model();
        active.relative_path = Set(Some(new_rel));
        active.updated_at = Set(UtcSeconds::new(self.clock.now()));
        if let Err(db_err) = active.update(self.db.conn()).await {
            if let (Ok(from), Ok(to)) =
                (storage.at(&dest_path).await, storage.at(&source_path).await)
            {
                let _ = storage::rename(&from, &to).await;
            }
            return error_detail(
                Some(source_path),
                Some(dest_path),
                &format!("database update failed: {db_err}"),
            );
        }
        if let Some(parent) = Path::new(&source_path).parent() {
            dirs::prune_empty(&parent.to_string_lossy(), &lp.path).await;
        }
        let action = match placed {
            PlacedKind::Hardlink => OrganizeAction::Hardlink,
            PlacedKind::Copy => OrganizeAction::Copy,
            PlacedKind::Move | PlacedKind::Skip | PlacedKind::Exists => OrganizeAction::Move,
        };
        OrganizeDetail {
            source: Some(source_path),
            destination: Some(dest_path),
            action,
            reason: None,
        }
    }
}

/// Whether another local file already sits at `dest`. S3 destinations are
/// refused by [`place_file`] itself.
async fn occupied(source: &str, dest: &str) -> bool {
    !is_s3_path(dest)
        && tokio::fs::symlink_metadata(mydia_core::paths::to_native(dest))
            .await
            .is_ok()
        && !same_file(source, dest).await
}

fn error_detail(
    source: Option<String>,
    destination: Option<String>,
    reason: &str,
) -> OrganizeDetail {
    OrganizeDetail {
        source,
        destination,
        action: OrganizeAction::Error,
        reason: Some(reason.to_owned()),
    }
}

#[cfg(test)]
mod partial_name_tests {
    use super::{partial_path, phash2, sanitize_folder_name};

    /// A title is a folder name, never a place outside the library.
    #[test]
    fn a_title_of_dots_does_not_leave_the_library() {
        assert_eq!(sanitize_folder_name(".."), "__");
        assert_eq!(sanitize_folder_name(" . "), "_");
        assert_eq!(sanitize_folder_name("..."), "...");
        let filed = crate::imports::media_import::paths::sanitize_filename("..");
        assert_eq!(filed, "__");
    }

    /// `:erlang.phash2/1` of each binary, from the Erlang runtime
    /// (`elixir -e 'IO.puts(:erlang.phash2("..."))'`). The lengths cover every
    /// remainder of the 12-byte blocks and non-ASCII bytes (a destination is
    /// never empty, and the empty binary is hashed differently by Erlang).
    #[test]
    fn phash2_matches_the_erlang_runtime() {
        for (input, want) in [
            ("a", 112_802_447),
            ("abcd", 132_321_803),
            ("abcde", 101_564_595),
            ("abcdefgh", 72_227_102),
            ("abcdefghi", 74_573_224),
            ("abcdefghijk", 96_993_671),
            ("abcdefghijkl", 15_432_855),
            ("abcdefghijklm", 11_441_572),
            ("/lib/a.mkv", 21_651_767),
            ("/m/Film (2020)/film.mkv", 122_430_637),
            (
                "/media/movies/The Matrix (1999)/The Matrix (1999) - 1080p.mkv",
                108_124_941,
            ),
            ("/tmp/émilie/Ünicode ✓.mkv", 72_506_752),
        ] {
            assert_eq!(phash2(input.as_bytes()), want, "{input:?}");
        }
    }

    /// `FileOrganizer.partial_path/1`:
    /// `Path.join(Path.dirname(dest), ".mydia-partial-#{:erlang.phash2(dest)}")`.
    #[test]
    fn partial_path_is_a_hidden_sibling_named_by_the_destination_hash() {
        assert_eq!(
            partial_path("/m/Film (2020)/film.mkv"),
            std::path::PathBuf::from("/m/Film (2020)/.mydia-partial-122430637")
        );
        assert_eq!(
            partial_path("/lib/a.mkv"),
            std::path::PathBuf::from("/lib/.mydia-partial-21651767")
        );
    }
}

//! Playable files: what streaming, subtitles and p2p need to serve a media
//! file, resolved from a file, movie or episode id under the caller's
//! restrictions (Elixir `MediaAccess`, `FileRanking`, `MediaFile.absolute_path/1`),
//! and hosted artwork files (`PosterStore.path_for/1`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::SystemTime;

use mydia_core::auth::Principal;
use mydia_db::dialect::ScanOrder as _;
use mydia_db::types::DbUuid;
use regex::Regex;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::entities::{episodes, media_files, media_items};
use crate::ranking::{self, Ranked};
use crate::{Library, LibraryError, scope};

/// What a caller names when it wants a file to play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileRef {
    /// A `media_files.id`, extras included.
    File(Uuid),
    /// A `media_files.id` that must be a version of its item
    /// (`MediaFile.versions/0`): an extra is not found.
    Version(Uuid),
    /// A movie (`media_items.id`): its best version file.
    Movie(Uuid),
    /// An episode (`episodes.id`): the best version file covering it, also
    /// for the later episodes of a multi-episode file.
    Episode(Uuid),
}

/// A media file ready to serve.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayableFile {
    pub id: Uuid,
    /// `media_files.media_item_id` (NULL for episode files).
    pub media_item_id: Option<Uuid>,
    /// `media_files.episode_id`.
    pub episode_id: Option<Uuid>,
    /// The library root joined with the relative path. `None` for a file on
    /// an S3 backend (`s3://` root), or without a library path or relative
    /// path (Elixir's `absolute_path/1` is nil then too).
    pub local_path: Option<PathBuf>,
    /// `media_files.relative_path`.
    pub relative_path: Option<String>,
    /// The library root (`library_paths.path`), when known.
    pub library_root: Option<String>,
    pub size: Option<i64>,
    /// `metadata.container` (`mkv`, `mp4`, ...).
    pub container: Option<String>,
    /// `metadata.format_name` (ffprobe's raw format names, e.g.
    /// `mov,mp4,m4a,3gp,3g2,mj2`), used by container detection's fallback.
    pub format_name: Option<String>,
    pub resolution: Option<String>,
    /// `media_files.codec`.
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    /// `metadata.width` / `metadata.height`.
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub bitrate: Option<i64>,
    /// `metadata.duration`, seconds.
    pub duration: Option<f64>,
    /// The stored enum: `hdr10`, `hdr10_plus` or `hlg` (Dolby Vision is
    /// the profile, not this).
    pub hdr_format: Option<String>,
    pub dolby_vision_profile: Option<i32>,
    pub dolby_vision_bl_compat_id: Option<i32>,
    /// Every stream from `metadata.streams`; `None` when detailed capture
    /// has not run for this file (no `streams` list stored).
    pub streams: Option<Vec<StreamInfo>>,
    /// The file's modification time on disk, when it is local and exists.
    pub mtime: Option<SystemTime>,
}

impl PlayableFile {
    /// `Hdr.display/1`: `Dolby Vision` for any profile, else the base.
    pub fn hdr_display(&self) -> Option<&'static str> {
        hdr_display(self.hdr_format.as_deref(), self.dolby_vision_profile)
    }
}

/// `Hdr.display/1` over the three stored HDR columns.
pub(crate) fn hdr_display(base: Option<&str>, dv_profile: Option<i32>) -> Option<&'static str> {
    if dv_profile.is_some() {
        return Some("Dolby Vision");
    }
    match base {
        Some("hdr10_plus") => Some("HDR10+"),
        Some("hdr10") => Some("HDR10"),
        Some("hlg") => Some("HLG"),
        _ => None,
    }
}

/// What kind of elementary stream a [`StreamInfo`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    Video,
    Audio,
    Subtitle,
}

/// One stored stream (`Mydia.Library.Structs.StreamInfo`), as ffprobe
/// reported it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamInfo {
    pub index: Option<i64>,
    /// `None` when the stored type is missing or unknown.
    pub kind: Option<StreamKind>,
    pub codec: Option<String>,
    pub codec_long: Option<String>,
    pub profile: Option<String>,
    pub level: Option<i64>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub bitrate: Option<i64>,
    pub is_default: Option<bool>,
    pub is_forced: Option<bool>,
    pub is_hearing_impaired: Option<bool>,
    pub is_commentary: Option<bool>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub frame_rate: Option<f64>,
    pub pixel_format: Option<String>,
    pub bit_depth: Option<i64>,
    pub color_space: Option<String>,
    pub color_transfer: Option<String>,
    pub color_primaries: Option<String>,
    pub dolby_vision_profile: Option<i64>,
    pub dolby_vision_bl_compat_id: Option<i64>,
    pub aspect_ratio: Option<String>,
    pub channels: Option<i64>,
    pub channel_layout: Option<String>,
    pub sample_rate: Option<i64>,
}

impl StreamInfo {
    /// `StreamInfo.from_map/1` over one stored entry.
    fn from_map(m: &Map<String, Value>) -> StreamInfo {
        let s = |k: &str| m.get(k).and_then(Value::as_str).map(str::to_owned);
        let i = |k: &str| m.get(k).and_then(Value::as_i64);
        let b = |k: &str| m.get(k).and_then(Value::as_bool);
        StreamInfo {
            index: i("index"),
            kind: match m.get("type").and_then(Value::as_str) {
                Some("video") => Some(StreamKind::Video),
                Some("audio") => Some(StreamKind::Audio),
                Some("subtitle") => Some(StreamKind::Subtitle),
                _ => None,
            },
            codec: s("codec"),
            codec_long: s("codec_long"),
            profile: s("profile"),
            level: i("level"),
            language: s("language"),
            title: s("title"),
            bitrate: i("bitrate"),
            is_default: b("is_default"),
            is_forced: b("is_forced"),
            is_hearing_impaired: b("is_hearing_impaired"),
            is_commentary: b("is_commentary"),
            width: i("width"),
            height: i("height"),
            frame_rate: m.get("frame_rate").and_then(Value::as_f64),
            pixel_format: s("pixel_format"),
            bit_depth: i("bit_depth"),
            color_space: s("color_space"),
            color_transfer: s("color_transfer"),
            color_primaries: s("color_primaries"),
            dolby_vision_profile: i("dolby_vision_profile"),
            dolby_vision_bl_compat_id: i("dolby_vision_bl_compat_id"),
            aspect_ratio: s("aspect_ratio"),
            channels: i("channels"),
            channel_layout: s("channel_layout"),
            sample_rate: i("sample_rate"),
        }
    }
}

/// `media_files.metadata` (`FileMetadata`), read leniently.
pub(crate) struct FileMeta(Map<String, Value>);

impl FileMeta {
    pub(crate) fn parse(text: Option<&str>) -> FileMeta {
        match text.and_then(|t| serde_json::from_str(t).ok()) {
            Some(Value::Object(map)) => FileMeta(map),
            _ => FileMeta(Map::new()),
        }
    }

    pub(crate) fn container(&self) -> Option<String> {
        self.0
            .get("container")
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    pub(crate) fn format_name(&self) -> Option<String> {
        self.0
            .get("format_name")
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    pub(crate) fn duration(&self) -> Option<f64> {
        self.0.get("duration").and_then(Value::as_f64)
    }

    fn int(&self, key: &str) -> Option<i64> {
        self.0.get(key).and_then(Value::as_i64)
    }

    /// `FileMetadata.streams`: `None` unless a list is stored; entries that
    /// are not objects are dropped (`normalize_streams/1`).
    pub(crate) fn streams(&self) -> Option<Vec<StreamInfo>> {
        let list = self.0.get("streams")?.as_array()?;
        Some(
            list.iter()
                .filter_map(Value::as_object)
                .map(StreamInfo::from_map)
                .collect(),
        )
    }
}

impl Ranked for media_files::Model {
    fn resolution(&self) -> Option<&str> {
        self.resolution.as_deref()
    }
    fn bitrate(&self) -> Option<i64> {
        self.bitrate.map(i64::from)
    }
    fn id(&self) -> Uuid {
        self.id.0
    }
}

/// `MediaFile.absolute_path/1`: `None` for an `s3://` root or a missing
/// part. A leading `/` on the relative path is ignored, as `Path.join/2`
/// does.
pub(crate) fn absolute_path(root: Option<&str>, relative: Option<&str>) -> Option<PathBuf> {
    let (root, relative) = (root?, relative?);
    if root.starts_with("s3://") {
        return None;
    }
    Some(mydia_core::paths::to_native(&mydia_core::paths::absolute(
        root, relative,
    )))
}

/// Builds a [`PlayableFile`] from its row and library root, with the mtime
/// read from disk.
pub(crate) async fn playable(row: media_files::Model, root: Option<String>) -> PlayableFile {
    let meta = FileMeta::parse(row.metadata.as_deref());
    let local_path = absolute_path(root.as_deref(), row.relative_path.as_deref());
    let mtime = match &local_path {
        Some(path) => tokio::fs::metadata(path)
            .await
            .ok()
            .and_then(|m| m.modified().ok()),
        None => None,
    };
    PlayableFile {
        id: row.id.0,
        media_item_id: row.media_item_id.map(|u| u.0),
        episode_id: row.episode_id.map(|u| u.0),
        local_path,
        relative_path: row.relative_path,
        library_root: root,
        size: row.size,
        container: meta.container(),
        format_name: meta.format_name(),
        resolution: row.resolution,
        video_codec: row.codec,
        audio_codec: row.audio_codec,
        width: meta.int("width"),
        height: meta.int("height"),
        bitrate: row.bitrate.map(i64::from),
        duration: meta.duration(),
        hdr_format: row.hdr_format,
        dolby_vision_profile: row.dolby_vision_profile,
        dolby_vision_bl_compat_id: row.dolby_vision_bl_compat_id,
        streams: meta.streams(),
        mtime,
    }
}

/// Hosted poster names (`PosterStore`'s `@filename_regex`).
#[allow(
    clippy::expect_used,
    reason = "static pattern, exercised by the unit tests"
)]
static POSTER_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[0-9a-f-]+-[0-9a-f]{8}\.(jpg|png|webp)\z").expect("static pattern")
});

/// The generated-media base (`GeneratedMedia.base_path/0`): release builds
/// use Elixir's production value, `/data/generated`; debug builds Elixir's
/// development default, `priv/generated`.
pub fn generated_media_base() -> PathBuf {
    if cfg!(debug_assertions) {
        PathBuf::from("priv/generated")
    } else {
        PathBuf::from("/data/generated")
    }
}

impl Library {
    /// The file `r` names, as `p` may play it: a file by id (not in the
    /// trash), or the best version file of a movie or an episode
    /// (`FileRanking.best/1` over untrashed, non-extra files linked by
    /// `media_files.media_item_id` / `episode_id`). A missing, trashed or
    /// hidden file and a missing or hidden movie or episode are
    /// [`LibraryError::NotFound`]; a visible movie or episode without a
    /// version file is [`LibraryError::NoFiles`].
    pub async fn playable_file(
        &self,
        p: &Principal,
        r: FileRef,
    ) -> Result<PlayableFile, LibraryError> {
        self.playable_file_chosen(p, r, ranking::best).await
    }

    /// The file Play All queues for `r` (`Collections.get_playable_items/3`'s
    /// `get_best_file/1`): the version ranked highest by
    /// `resolution_priority/1` rather than [`Library::playable_file`]'s
    /// `FileRanking.best/1`, over the same untrashed, non-extra versions.
    pub async fn playable_file_by_resolution_priority(
        &self,
        p: &Principal,
        r: FileRef,
    ) -> Result<PlayableFile, LibraryError> {
        self.playable_file_chosen(p, r, ranking::best_for_play_all)
            .await
    }

    /// The file an offline download serves (`DownloadService.get_media_file/3`):
    /// the first version listed for the movie or episode, not the best one,
    /// and for an episode only a file naming it in `media_files.episode_id`.
    pub async fn downloadable_file(
        &self,
        p: &Principal,
        r: FileRef,
    ) -> Result<PlayableFile, LibraryError> {
        let mut files = match r {
            FileRef::File(_) | FileRef::Version(_) => return self.playable_file(p, r).await,
            FileRef::Movie(id) => {
                self.visible_item(p, id).await?;
                self.listed_item_files(&[id]).await?.remove(&id)
            }
            FileRef::Episode(id) => {
                self.visible_episode(p, id).await?;
                self.episode_files_by_id(&[id]).await?.remove(&id)
            }
        }
        .unwrap_or_default();
        files.truncate(1);
        let mut files = self.playables(files).await?;
        files.pop().ok_or(LibraryError::NoFiles)
    }

    async fn playable_file_chosen(
        &self,
        p: &Principal,
        r: FileRef,
        choose: impl FnOnce(Vec<media_files::Model>) -> Option<media_files::Model>,
    ) -> Result<PlayableFile, LibraryError> {
        let row = match r {
            FileRef::File(id) | FileRef::Version(id) => {
                let rows = match r {
                    FileRef::Version(_) => versions(),
                    _ => {
                        media_files::Entity::find().filter(media_files::Column::TrashedAt.is_null())
                    }
                };
                let row = rows
                    .filter(media_files::Column::Id.eq(DbUuid(id)))
                    .one(self.db.conn())
                    .await?
                    .ok_or(LibraryError::NotFound)?;
                if !self.file_visible(p, &row).await? {
                    return Err(LibraryError::NotFound);
                }
                row
            }
            FileRef::Movie(id) => {
                self.visible_item(p, id).await?;
                let files = versions()
                    .filter(media_files::Column::MediaItemId.eq(DbUuid(id)))
                    .order_by_stored(
                        self.db.backend(),
                        media_files::Entity,
                        media_files::Column::InsertedAt,
                        media_files::Column::Id,
                    )
                    .all(self.db.conn())
                    .await?;
                choose(files).ok_or(LibraryError::NoFiles)?
            }
            FileRef::Episode(id) => {
                self.visible_episode(p, id).await?;
                let mut covering = self.covering_episode_files(&[id]).await?;
                let files = covering.remove(&id).unwrap_or_default();
                choose(files).ok_or(LibraryError::NoFiles)?
            }
        };
        let mut files = self.playables(vec![row]).await?;
        files.pop().ok_or(LibraryError::NotFound)
    }

    /// Rows as [`PlayableFile`]s, with their library roots from the
    /// [`crate::hooks::LibraryPathDirectory`] hook. No access check: the
    /// caller reached the rows through a visible item.
    pub(crate) async fn playables(
        &self,
        rows: Vec<media_files::Model>,
    ) -> Result<Vec<PlayableFile>, LibraryError> {
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| r.library_path_id.map(|u| u.0))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let roots = self.library_roots(&ids).await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let root = row.library_path_id.and_then(|id| roots.get(&id.0).cloned());
            out.push(playable(row, root).await);
        }
        Ok(out)
    }

    /// Each stored library's root path, through the hook.
    pub(crate) async fn library_roots(
        &self,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, LibraryError> {
        match &self.paths {
            Some(hook) if !ids.is_empty() => {
                hook.roots(ids).await.map_err(LibraryError::LibraryPaths)
            }
            _ => Ok(HashMap::new()),
        }
    }

    /// Whether `p` may reach `file` (`FileAccess.authorize/2`): always for
    /// an unrestricted principal; otherwise its item (through the episode
    /// when `media_item_id` is NULL) must exist and be visible.
    pub(crate) async fn file_visible(
        &self,
        p: &Principal,
        file: &media_files::Model,
    ) -> Result<bool, LibraryError> {
        if scope::condition(p).is_none() {
            return Ok(true);
        }
        let item = match (file.media_item_id, file.episode_id) {
            (Some(item), _) => Some(item),
            (None, Some(episode)) => episodes::Entity::find_by_id(episode)
                .one(self.db.conn())
                .await?
                .map(|e| e.media_item_id),
            (None, None) => None,
        };
        let Some(item) = item else { return Ok(false) };
        Ok(scope::restrict(media_items::Entity::find_by_id(item), p)
            .one(self.db.conn())
            .await?
            .is_some())
    }

    /// A hosted poster file under `<generated media>/posters/`
    /// (`PosterStore.path_for/1`): only names of the poster scheme that
    /// exist as regular files.
    pub fn artwork_file(&self, name: &str) -> Option<PathBuf> {
        if !POSTER_NAME.is_match(name) {
            return None;
        }
        let path = self.generated_base.join("posters").join(name);
        path.is_file().then_some(path)
    }
}

/// Untrashed, non-extra files (`MediaFile.versions/0`).
pub(crate) fn versions() -> sea_orm::Select<media_files::Entity> {
    media_files::Entity::find()
        .filter(media_files::Column::TrashedAt.is_null())
        .filter(media_files::Column::ExtraKind.is_null())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr_display_prefers_dolby_vision() {
        assert_eq!(hdr_display(Some("hdr10"), Some(8)), Some("Dolby Vision"));
        assert_eq!(hdr_display(Some("hdr10_plus"), None), Some("HDR10+"));
        assert_eq!(hdr_display(Some("hlg"), None), Some("HLG"));
        assert_eq!(hdr_display(None, None), None);
    }

    #[test]
    #[cfg(windows)]
    fn absolute_path_keeps_foreign_root_on_windows() {
        assert_eq!(
            absolute_path(Some("/media/tv"), Some("/Show/a.mkv")),
            Some(PathBuf::from(r"\media\tv\Show\a.mkv"))
        );
    }

    #[test]
    fn absolute_path_joins_and_skips_s3() {
        assert_eq!(
            absolute_path(Some("/media"), Some("/a/b.mkv")),
            Some(PathBuf::from("/media/a/b.mkv"))
        );
        assert_eq!(absolute_path(Some("s3://b/p"), Some("a.mkv")), None);
        assert_eq!(absolute_path(None, Some("a.mkv")), None);
    }

    #[test]
    fn poster_names() {
        assert!(POSTER_NAME.is_match("0f3c-1a2b3c4d.jpg"));
        assert!(!POSTER_NAME.is_match("../x-1a2b3c4d.jpg"));
        assert!(!POSTER_NAME.is_match("a-1a2b3c4d.gif"));
        assert!(!POSTER_NAME.is_match("a-1a2b3c4d.jpg\n"));
    }
}

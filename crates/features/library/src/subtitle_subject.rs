//! What the `subtitles` slice needs to search providers for a file and to
//! store a downloaded subtitle beside it (Elixir
//! `Subtitles.fetch_media_file_with_associations/1`,
//! `Sidecars.siblings_in_dir/2`, `SubtitleSearch.season_media_files/2`).
//! No access checks: callers have already authorized the file.

use mydia_db::types::DbUuid;
use sea_orm::{
    ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _,
    QueryTrait as _,
};
use uuid::Uuid;

use crate::entities::{episodes, media_file_episodes, media_files, media_items};
use crate::ranking::{self, Ranked};
use crate::{Library, LibraryError, PlayableFile};

/// The movie or series a file belongs to, as providers search for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubjectItem {
    pub imdb_id: Option<String>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    /// `media_items.type == "tv_show"`.
    pub tv_show: bool,
}

/// A media file with what subtitle search reads about it.
#[derive(Debug, Clone)]
pub struct SubtitleSubject {
    pub file: PlayableFile,
    pub library_path_id: Option<Uuid>,
    /// The file's movie, else its episode's series.
    pub item: Option<SubjectItem>,
    /// `(season_number, episode_number)` of an episode file.
    pub episode: Option<(i32, i32)>,
    /// Trashed files are included (Elixir's lookups do not filter them).
    pub trashed: bool,
}

/// A media file sharing a directory with another, trashed or not.
#[derive(Debug, Clone, PartialEq)]
pub struct SiblingFile {
    pub id: Uuid,
    /// Its storage path (absolute local path or `s3://` URI).
    pub path: String,
    resolution: Option<String>,
    bitrate: Option<i64>,
}

impl Ranked for SiblingFile {
    fn resolution(&self) -> Option<&str> {
        self.resolution.as_deref()
    }
    fn bitrate(&self) -> Option<i64> {
        self.bitrate
    }
    fn id(&self) -> Uuid {
        self.id
    }
}

/// `FileRanking.best/1` over siblings.
pub fn best_sibling(files: Vec<SiblingFile>) -> Option<SiblingFile> {
    ranking::best(files)
}

fn item(row: &media_items::Model) -> SubjectItem {
    SubjectItem {
        imdb_id: row.imdb_id.clone(),
        tmdb_id: row.tmdb_id,
        tvdb_id: row.tvdb_id,
        tv_show: row.r#type == "tv_show",
    }
}

impl Library {
    /// The file `file_id` (trashed included) with its movie or series ids
    /// and episode numbers; `None` when there is no such file.
    pub async fn subtitle_subject(
        &self,
        file_id: Uuid,
    ) -> Result<Option<SubtitleSubject>, LibraryError> {
        let Some(row) = media_files::Entity::find_by_id(DbUuid(file_id))
            .one(self.db.conn())
            .await?
        else {
            return Ok(None);
        };
        let mut subject_item = None;
        let mut episode = None;
        if let Some(item_id) = row.media_item_id {
            subject_item = media_items::Entity::find_by_id(item_id)
                .one(self.db.conn())
                .await?
                .as_ref()
                .map(item);
        } else if let Some(episode_id) = row.episode_id
            && let Some(ep) = episodes::Entity::find_by_id(episode_id)
                .one(self.db.conn())
                .await?
        {
            subject_item = media_items::Entity::find_by_id(ep.media_item_id)
                .one(self.db.conn())
                .await?
                .as_ref()
                .map(item);
            if subject_item.is_some() {
                episode = Some((ep.season_number, ep.episode_number));
            }
        }
        let library_path_id = row.library_path_id.map(|u| u.0);
        let trashed = row.trashed_at.is_some();
        let mut files = self.playables(vec![row]).await?;
        let Some(file) = files.pop() else {
            return Ok(None);
        };
        Ok(Some(SubtitleSubject {
            file,
            library_path_id,
            item: subject_item,
            episode,
            trashed,
        }))
    }

    /// Every media file of `library_path_id` (trashed included) whose stored
    /// path sits directly in `dir` (a local directory or `s3://` prefix).
    pub async fn files_in_dir(
        &self,
        library_path_id: Uuid,
        dir: &str,
    ) -> Result<Vec<SiblingFile>, LibraryError> {
        let rows = media_files::Entity::find()
            .filter(media_files::Column::LibraryPathId.eq(DbUuid(library_path_id)))
            .all(self.db.conn())
            .await?;
        let roots = self.library_roots(&[library_path_id]).await?;
        let root = roots.get(&library_path_id).map(String::as_str);
        let target = dir.trim_end_matches('/');
        Ok(rows
            .into_iter()
            .filter_map(|row| {
                let rel = row.relative_path.as_deref()?;
                let path = match root {
                    Some(root) if root.starts_with("s3://") => {
                        crate::maintenance::dirs::join_storage(root, rel)
                    }
                    Some(root) => mydia_core::paths::absolute(root, rel),
                    None => return None,
                };
                let parent = path.rsplit_once('/').map_or("", |(p, _)| p);
                (parent == target).then(|| SiblingFile {
                    id: row.id.0,
                    path,
                    resolution: row.resolution,
                    bitrate: row.bitrate.map(i64::from),
                })
            })
            .collect())
    }

    /// The untrashed files of a series' season, in episode order and, for
    /// each episode, by id (`Episode.media_files`). A file covering several
    /// episodes comes once for each, as in Elixir.
    pub async fn season_file_ids(
        &self,
        media_item_id: Uuid,
        season_number: i32,
    ) -> Result<Vec<Uuid>, LibraryError> {
        let mut eps = episodes::Entity::find()
            .filter(episodes::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .filter(episodes::Column::SeasonNumber.eq(season_number))
            .all(self.db.conn())
            .await?;
        eps.sort_by_key(|e| e.episode_number);
        let mut out = Vec::new();
        for ep in eps {
            let linked = media_file_episodes::Entity::find()
                .select_only()
                .column(media_file_episodes::Column::MediaFileId)
                .filter(media_file_episodes::Column::EpisodeId.eq(ep.id))
                .into_query();
            let files: Vec<DbUuid> = media_files::Entity::find()
                .select_only()
                .column(media_files::Column::Id)
                .filter(media_files::Column::Id.in_subquery(linked))
                .filter(media_files::Column::TrashedAt.is_null())
                .order_by_asc(media_files::Column::Id)
                .into_tuple()
                .all(self.db.conn())
                .await?;
            out.extend(files.into_iter().map(|f| f.0));
        }
        Ok(out)
    }
}

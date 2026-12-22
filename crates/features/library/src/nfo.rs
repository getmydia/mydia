//! NFO sidecar data (`Mydia.Metadata.NfoWriter`'s inputs): the item, its
//! episodes and its active files grouped by the library path they live in.
//!
//! The XML and the writes live in the `metadata` slice, which implements
//! [`crate::hooks::MediaNfoWriter`]; this module only reads what that writer
//! needs through the library's own tables and the `LibraryPathDirectory` hook.

use chrono::NaiveDate;
use mydia_db::types::DbUuid;
use sea_orm::{
    ColumnTrait as _, Condition, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    QuerySelect as _,
};
use uuid::Uuid;

use crate::entities::{episodes, media_files, media_items};
use crate::{Library, LibraryError};

/// A library path that holds one of the item's active files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NfoLibraryPath {
    pub id: Uuid,
    /// `library_paths.path`: an absolute directory or `s3://...` root.
    pub path: String,
    /// `library_paths.write_nfo`: the "Write NFO Files" toggle.
    pub write_nfo: bool,
}

/// One active (untrashed) media file with a relative path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NfoFile {
    pub library_path_id: Uuid,
    /// The episode the file belongs to; `None` for a movie (or a show's
    /// direct file).
    pub episode_id: Option<Uuid>,
    pub relative_path: String,
}

/// One episode row of the item (`media_item.episodes`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NfoEpisode {
    pub id: Uuid,
    pub season_number: i32,
    pub episode_number: i32,
    pub title: Option<String>,
    pub air_date: Option<NaiveDate>,
    /// The stored provider metadata JSON (`episodes.metadata`).
    pub metadata_json: Option<String>,
}

/// Everything `NfoWriter.maybe_write_nfos/1` reads from a media item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NfoMediaItem {
    pub id: Uuid,
    /// `movie` or `tv_show`.
    pub media_type: String,
    pub title: String,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    /// `media_items.metadata`, the provider metadata JSON.
    pub metadata_json: Option<String>,
    pub episodes: Vec<NfoEpisode>,
    /// The item's active files, in library paths the hook resolved.
    pub files: Vec<NfoFile>,
    /// Each path referenced by `files`, with its root and `write_nfo`.
    pub library_paths: Vec<NfoLibraryPath>,
}

/// The selected `media_files` columns `nfo_target` reads.
type NfoFileRow = (
    Option<DbUuid>,
    Option<DbUuid>,
    Option<DbUuid>,
    Option<String>,
);

impl Library {
    /// The inputs of `NfoWriter.maybe_write_nfos/1` for `media_item_id`, or
    /// `None` when the item does not exist.
    ///
    /// Files are the item's own untrashed files (`media_item_id = id`) plus
    /// its episodes' untrashed files (`episode_id` in the show's episodes):
    /// movie files carry `media_item_id`, episode files carry `episode_id`
    /// (`Mydia.Library.MediaFile`'s one-parent rule), while `NfoWriter`'s TV
    /// branch walks one preloaded `media_files` list.
    #[allow(
        clippy::too_many_lines,
        reason = "one NfoWriter input query and filter port"
    )]
    pub async fn nfo_target(
        &self,
        media_item_id: Uuid,
    ) -> Result<Option<NfoMediaItem>, LibraryError> {
        let Some(item) = media_items::Entity::find_by_id(DbUuid(media_item_id))
            .one(self.db.conn())
            .await?
        else {
            return Ok(None);
        };
        let episode_rows = episodes::Entity::find()
            .filter(episodes::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .order_by_asc(episodes::Column::SeasonNumber)
            .order_by_asc(episodes::Column::EpisodeNumber)
            .all(self.db.conn())
            .await?;
        let episode_ids: Vec<DbUuid> = episode_rows.iter().map(|e| e.id).collect();

        let mut condition =
            Condition::any().add(media_files::Column::MediaItemId.eq(DbUuid(media_item_id)));
        if !episode_ids.is_empty() {
            condition = condition.add(media_files::Column::EpisodeId.is_in(episode_ids));
        }
        let file_rows: Vec<NfoFileRow> = media_files::Entity::find()
            .select_only()
            .column(media_files::Column::LibraryPathId)
            .column(media_files::Column::EpisodeId)
            .column(media_files::Column::MediaItemId)
            .column(media_files::Column::RelativePath)
            .filter(media_files::Column::TrashedAt.is_null())
            .filter(media_files::Column::RelativePath.is_not_null())
            .filter(media_files::Column::LibraryPathId.is_not_null())
            .filter(condition)
            .into_tuple()
            .all(self.db.conn())
            .await?;

        let path_ids: Vec<String> = file_rows
            .iter()
            .filter_map(|(lp, _, _, _)| lp.map(|u| u.0.to_string()))
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        let mut library_paths: Vec<NfoLibraryPath> = Vec::new();
        if let Some(paths) = &self.paths {
            for path_id in path_ids {
                let Ok(Some(data)) = paths.get(&path_id).await else {
                    continue;
                };
                let Ok(id) = Uuid::parse_str(&data.id) else {
                    continue;
                };
                library_paths.push(NfoLibraryPath {
                    id,
                    path: data.path,
                    write_nfo: data.write_nfo,
                });
            }
        }

        let known: std::collections::HashSet<Uuid> = library_paths.iter().map(|p| p.id).collect();
        let files = file_rows
            .into_iter()
            .filter_map(
                |(library_path_id, episode_id, media_item_id, relative_path)| {
                    let library_path_id = library_path_id?.0;
                    if !known.contains(&library_path_id) {
                        return None;
                    }
                    let relative_path = relative_path?;
                    // An episode file belongs to its episode; the item's own
                    // files carry `media_item_id`.
                    let episode_id = episode_id.filter(|_| media_item_id.is_none()).map(|u| u.0);
                    Some(NfoFile {
                        library_path_id,
                        episode_id,
                        relative_path,
                    })
                },
            )
            .collect();

        let episodes = episode_rows
            .into_iter()
            .map(|e| NfoEpisode {
                id: e.id.0,
                season_number: e.season_number,
                episode_number: e.episode_number,
                title: e.title,
                air_date: e.air_date.map(|d| d.0),
                metadata_json: e.metadata,
            })
            .collect();

        Ok(Some(NfoMediaItem {
            id: item.id.0,
            media_type: item.r#type,
            title: item.title,
            tmdb_id: item.tmdb_id,
            tvdb_id: item.tvdb_id,
            metadata_json: item.metadata,
            episodes,
            files,
            library_paths,
        }))
    }
}

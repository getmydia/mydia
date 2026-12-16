//! Generated trickplay files (`ThumbnailController`) and the display titles
//! of media files, for slices that hold file ids in their own rows.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use mydia_core::auth::Principal;
use mydia_db::types::DbUuid;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use uuid::Uuid;

use crate::entities::{episodes, media_files, media_items};
use crate::{Library, LibraryError};

/// Which generated file of a media file (`GeneratedMedia` content types).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trickplay {
    /// The `WebVTT` cue file (`vtt_blob`).
    Vtt,
    /// The sprite sheet JPEG (`sprite_blob`).
    Sprite,
}

impl Trickplay {
    fn directory(self) -> &'static str {
        match self {
            Trickplay::Vtt => "vtt",
            Trickplay::Sprite => "sprites",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Trickplay::Vtt => "vtt",
            Trickplay::Sprite => "jpg",
        }
    }
}

/// A file's title as the dashboard shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTitle {
    /// The movie's title, or the show's for an episode file.
    pub title: String,
    /// `SxxEyy` and the episode title, for an episode file.
    pub episode: Option<String>,
    /// `movie` or `episode`.
    pub kind: &'static str,
}

impl Library {
    /// The generated `kind` file of media file `id` as `p` may read it.
    /// `Ok(None)`: the file has none (the column is NULL, or not a safe
    /// checksum). The path may not exist on disk. A missing or hidden file
    /// is `NotFound` (a trashed file still has its files, as in Elixir).
    pub async fn trickplay_file(
        &self,
        p: &Principal,
        id: Uuid,
        kind: Trickplay,
    ) -> Result<Option<PathBuf>, LibraryError> {
        let row = media_files::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(LibraryError::NotFound)?;
        if !self.file_visible(p, &row).await? {
            return Err(LibraryError::NotFound);
        }
        let blob = match kind {
            Trickplay::Vtt => row.vtt_blob,
            Trickplay::Sprite => row.sprite_blob,
        };
        // `GeneratedMedia.build_path/2`: <base>/<dir>/xx/xx/<checksum>.<ext>.
        let Some(checksum) =
            blob.filter(|c| c.len() >= 4 && c.bytes().all(|b| b.is_ascii_alphanumeric()))
        else {
            return Ok(None);
        };
        Ok(Some(
            self.generated_base
                .join(kind.directory())
                .join(&checksum[0..2])
                .join(&checksum[2..4])
                .join(format!("{checksum}.{}", kind.extension())),
        ))
    }

    /// Titles for media files, unrestricted (the caller is an admin view).
    /// A file that is gone, or has neither an episode nor an item, is absent.
    pub async fn file_titles(
        &self,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, FileTitle>, LibraryError> {
        let mut out = HashMap::new();
        if ids.is_empty() {
            return Ok(out);
        }
        let files = media_files::Entity::find()
            .filter(media_files::Column::Id.is_in(ids.iter().map(|i| DbUuid(*i))))
            .all(self.db.conn())
            .await?;
        let episode_ids: Vec<DbUuid> = files.iter().filter_map(|f| f.episode_id).collect();
        let eps: HashMap<DbUuid, episodes::Model> = if episode_ids.is_empty() {
            HashMap::new()
        } else {
            episodes::Entity::find()
                .filter(episodes::Column::Id.is_in(episode_ids))
                .all(self.db.conn())
                .await?
                .into_iter()
                .map(|e| (e.id, e))
                .collect()
        };
        let item_ids: HashSet<DbUuid> = files
            .iter()
            .filter(|f| f.episode_id.is_none())
            .filter_map(|f| f.media_item_id)
            .chain(eps.values().map(|e| e.media_item_id))
            .collect();
        let items: HashMap<DbUuid, media_items::Model> = if item_ids.is_empty() {
            HashMap::new()
        } else {
            media_items::Entity::find()
                .filter(media_items::Column::Id.is_in(item_ids))
                .all(self.db.conn())
                .await?
                .into_iter()
                .map(|m| (m.id, m))
                .collect()
        };
        for file in files {
            let title = if let Some(ep) = file.episode_id.and_then(|id| eps.get(&id)) {
                items.get(&ep.media_item_id).map(|show| FileTitle {
                    title: show.title.clone(),
                    episode: Some(match &ep.title {
                        Some(t) if !t.is_empty() => {
                            format!("S{:02}E{:02} {t}", ep.season_number, ep.episode_number)
                        }
                        _ => format!("S{:02}E{:02}", ep.season_number, ep.episode_number),
                    }),
                    kind: "episode",
                })
            } else {
                file.media_item_id
                    .and_then(|id| items.get(&id))
                    .map(|item| FileTitle {
                        title: item.title.clone(),
                        episode: None,
                        kind: "movie",
                    })
            };
            if let Some(title) = title {
                out.insert(file.id.0, title);
            }
        }
        Ok(out)
    }
}

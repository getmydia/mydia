//! Generated trickplay files (`ThumbnailController`) and the display titles
//! of media files, for slices that hold file ids in their own rows.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use mydia_core::auth::Principal;
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, QueryOrder as _, Set,
};
use uuid::Uuid;

use crate::entities::{episodes, media_files, media_items};
use crate::{Library, LibraryError, PlayableFile, library_type_compatible};

/// One changeset error (`Ecto.Changeset.add_error/4`).
fn add_error(
    errors: &mut BTreeMap<&'static str, Vec<String>>,
    field: &'static str,
    message: String,
) {
    errors.entry(field).or_default().push(message);
}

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

/// What the `ThumbnailGeneration` job stores on a media file
/// (`Library.update_media_file/2` with `cover_blob`, `generated_at` and,
/// when generated, `sprite_blob`/`vtt_blob` and `preview_blob`). The values
/// are `GeneratedMedia` checksums.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GeneratedMediaUpdate {
    pub cover_blob: String,
    /// The sprite sheet and `WebVTT` checksums, when sprites were generated.
    pub sprite: Option<(String, String)>,
    pub preview_blob: Option<String>,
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

    /// The generated-media base (`GeneratedMedia.base_path/0`).
    pub fn generated_base(&self) -> &Path {
        &self.generated_base
    }

    /// Media file `id` for background generation, unrestricted and trashed
    /// files included (`Repo.get(MediaFile, id)`); `None` when it is gone.
    pub async fn generation_file(&self, id: Uuid) -> Result<Option<PlayableFile>, LibraryError> {
        let Some(row) = media_files::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
        else {
            return Ok(None);
        };
        Ok(self.playables(vec![row]).await?.pop())
    }

    /// Non-extra files of library `library_path_id`, only those without a
    /// cover unless `regenerate` (`ThumbnailGeneration.process_library/3`).
    pub async fn generation_files_in_library(
        &self,
        library_path_id: Uuid,
        regenerate: bool,
    ) -> Result<Vec<Uuid>, LibraryError> {
        let mut select = media_files::Entity::find()
            .filter(media_files::Column::LibraryPathId.eq(DbUuid(library_path_id)))
            .filter(media_files::Column::ExtraKind.is_null());
        if !regenerate {
            select = select.filter(media_files::Column::CoverBlob.is_null());
        }
        Ok(select
            .order_by_asc(media_files::Column::Id)
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(|f| f.id.0)
            .collect())
    }

    /// Non-extra files without a cover whose library exists, of libraries of
    /// `library_type` when given
    /// (`ThumbnailGeneration.missing_thumbnail_file_ids/1`, an inner join on
    /// `library_paths`, which the [`crate::hooks::LibraryPathDirectory`]
    /// hook answers here).
    pub async fn generation_files_missing_cover(
        &self,
        library_type: Option<&str>,
    ) -> Result<Vec<Uuid>, LibraryError> {
        let Some(hook) = &self.paths else {
            return Ok(Vec::new());
        };
        let files = media_files::Entity::find()
            .filter(media_files::Column::CoverBlob.is_null())
            .filter(media_files::Column::ExtraKind.is_null())
            .filter(media_files::Column::LibraryPathId.is_not_null())
            .order_by_asc(media_files::Column::Id)
            .all(self.db.conn())
            .await?;
        let libraries: BTreeSet<Uuid> = files
            .iter()
            .filter_map(|f| f.library_path_id.map(|id| id.0))
            .collect();
        let mut kept = HashSet::new();
        for id in libraries {
            let library = hook
                .get(&id.to_string())
                .await
                .map_err(LibraryError::LibraryPaths)?;
            if library.is_some_and(|l| library_type.is_none_or(|t| l.r#type == t)) {
                kept.insert(id);
            }
        }
        Ok(files
            .into_iter()
            .filter(|f| f.library_path_id.is_some_and(|id| kept.contains(&id.0)))
            .map(|f| f.id.0)
            .collect())
    }

    /// Stores what the `ThumbnailGeneration` job generated for file `id`,
    /// with `generated_at` and `updated_at` set to now, after
    /// `MediaFile.changeset/2`'s validations for the row pass and with
    /// `EpisodeLinks.ensure_episode_link/1` keeping the file's join row. A
    /// file that is gone is [`LibraryError::NotFound`]; a row the changeset
    /// rejects is [`LibraryError::Invalid`].
    pub async fn record_generated_media(
        &self,
        id: Uuid,
        update: &GeneratedMediaUpdate,
    ) -> Result<(), LibraryError> {
        let Some(row) = media_files::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
        else {
            return Err(LibraryError::NotFound);
        };
        self.validate_generated_media_update(&row).await?;
        let now = UtcSeconds::new(self.clock.now());
        let cover_blob = update.cover_blob.clone();
        let sprite = update.sprite.clone();
        let preview_blob = update.preview_blob.clone();
        self.db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let mut model = row.into_active_model();
                    model.cover_blob = Set(Some(cover_blob));
                    model.generated_at = Set(Some(now));
                    model.updated_at = Set(now);
                    if let Some((sprite, vtt)) = sprite {
                        model.sprite_blob = Set(Some(sprite));
                        model.vtt_blob = Set(Some(vtt));
                    }
                    if let Some(preview_blob) = preview_blob {
                        model.preview_blob = Set(Some(preview_blob));
                    }
                    let saved = model.update(txn).await?;
                    if let Some(episode) = saved.episode_id {
                        crate::episode_links::ensure_episode_link(txn, saved.id, episode, now)
                            .await?;
                    }
                    Ok(())
                })
            })
            .await?;
        Ok(())
    }

    /// `MediaFile.changeset/2`'s validations for a generated-media update.
    /// Elixir applies the changeset to the whole row; these attrs write none
    /// of `media_item_id`, `episode_id`, `extra_kind`, `size` or `bitrate`,
    /// so `validate_tv_file_has_episode/1` and `validate_number/2` (which run
    /// only on written fields) do not fire. Errors are `field: message`,
    /// joined like Elixir's `format_changeset_errors/1`.
    async fn validate_generated_media_update(
        &self,
        row: &media_files::Model,
    ) -> Result<(), LibraryError> {
        let mut errors: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
        if row.relative_path.as_deref().is_none_or(str::is_empty) {
            add_error(&mut errors, "relative_path", "can't be blank".to_owned());
        }
        if row.library_path_id.is_none() {
            add_error(&mut errors, "library_path_id", "can't be blank".to_owned());
        }
        match (row.media_item_id, row.episode_id) {
            (None, None) => add_error(
                &mut errors,
                "media_item_id",
                "either media_item_id or episode_id must be set".to_owned(),
            ),
            (Some(_), Some(_)) => add_error(
                &mut errors,
                "media_item_id",
                "cannot set both media_item_id and episode_id".to_owned(),
            ),
            _ => {}
        }
        if let Some(library_path_id) = row.library_path_id
            && (row.media_item_id.is_some() || row.episode_id.is_some())
            && let Some(library_path) = self.path_get(&library_path_id.0.to_string()).await?
        {
            let media_item_type = match row.media_item_id {
                Some(item_id) => media_items::Entity::find_by_id(item_id)
                    .one(self.db.conn())
                    .await?
                    .map(|item| item.r#type),
                None => None,
            };
            if !library_type_compatible(
                &library_path.r#type,
                media_item_type.as_deref(),
                row.episode_id.is_some(),
            ) {
                if row.media_item_id.is_some() && library_path.r#type == "series" {
                    add_error(
                        &mut errors,
                        "media_item_id",
                        format!(
                            "cannot add movies to a library path configured for TV series only (path: {})",
                            library_path.path
                        ),
                    );
                } else if row.episode_id.is_some() && library_path.r#type == "movies" {
                    add_error(
                        &mut errors,
                        "episode_id",
                        format!(
                            "cannot add TV episodes to a library path configured for movies only (path: {})",
                            library_path.path
                        ),
                    );
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            let text = errors
                .iter()
                .map(|(field, messages)| format!("{field}: {}", messages.join(", ")))
                .collect::<Vec<_>>()
                .join("; ");
            Err(LibraryError::Invalid(text))
        }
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

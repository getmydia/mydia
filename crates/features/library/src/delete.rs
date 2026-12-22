//! Removing media items (`Mydia.Media.Deletion`, `DiskRemoval` and the
//! import-candidate parking of `ImportCandidates.Store`).
//!
//! Removing an item calls the [`crate::hooks::TorrentRemoval`] hook inside the
//! delete transaction with the torrent provenance read before deletion (the
//! flattened media-file provenance plus the downloads rows via
//! `DownloadActivity::client_torrents`); the `downloads` slice's
//! implementation enqueues `RemoveClientTorrent` jobs in the same transaction.
//! External subtitle sidecars go through
//! [`crate::hooks::SubtitleRemoval`], implemented by `subtitles`: planned before
//! the delete transaction, removed after it for the videos that went; without a
//! hook nothing is enqueued or deleted on the other slice's behalf.

use std::collections::{HashMap, HashSet};

use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::activity::{ActivityRecord, Severity};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, Condition, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, QuerySelect as _, Set,
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::{episodes, import_candidates, media_file_episodes, media_files, media_items};
use crate::hooks::{ClientTorrentRef, PlannedSidecar};
use crate::maintenance::dirs;
use crate::maintenance::move_item;
use crate::scan::anchor::anchor_for;
use crate::scan::parse::parse_with_path;
use crate::{Library, LibraryError};

/// What deleting an item from disk would do (`Mydia.Media.DiskRemoval.Preview`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryDeletePreview)]
pub struct DeletePreview {
    /// Folders that go with everything in them.
    pub remove: Vec<String>,
    /// Folders that stay because they also hold something else.
    pub keep: Vec<KeptPreview>,
    /// The item's files that are in none of these folders.
    pub loose_files: u64,
}

/// A folder that would stay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryDeletePreviewKept)]
pub struct KeptPreview {
    pub path: String,
    /// At most five things in it that are not the item's.
    pub holds: Vec<FolderContent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryDeletePreviewContent)]
pub struct FolderContent {
    pub name: String,
    /// A folder that could not be listed, so what it holds is unknown.
    pub unreadable: bool,
}

/// What deleting an item did on disk (`Mydia.Media.DiskRemoval`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeleteMediaItemResult {
    /// Files that could not be removed from disk (`files_failed`).
    pub files_failed: i64,
    pub files_deleted: usize,
    pub folders_removed: Vec<String>,
    /// Every folder kept, whether it holds other media or could not be
    /// removed (Elixir's `folders_kept`).
    pub folders_kept: Vec<String>,
    /// The kept folders whose removal failed, with the reason (Elixir's
    /// `{path, {:error, reason}}`); the rest of `folders_kept` hold other media
    /// (`{path, {:blocked, _}}`).
    pub folder_errors: Vec<(String, String)>,
}

/// `Path.rootname(path) <> ".nfo"` (`NfoWriter.delete_nfo_for_file/1`).
fn nfo_path_for(path: &str) -> String {
    let (dir, name) = match path.rsplit_once('/') {
        Some((dir, name)) => (Some(dir), name),
        None => (None, path),
    };
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    match dir {
        Some(dir) => format!("{dir}/{stem}.nfo"),
        None => format!("{stem}.nfo"),
    }
}

/// The torrent a media file's flattened metadata names (`Deletion.provenance/1`).
/// Elixir's `FileMetadata.to_map/1` merges `extra` into the top level, and
/// the Rust writers store `download_client`/`download_client_id` flat there.
fn torrent_ref(file: &media_files::Model) -> Option<ClientTorrentRef> {
    let value: Value = serde_json::from_str(file.metadata.as_deref()?).ok()?;
    let client = value.get("download_client")?.as_str()?;
    let client_id = value.get("download_client_id")?.as_str()?;
    if client.is_empty() || client_id.is_empty() {
        return None;
    }
    Some(ClientTorrentRef {
        client: client.to_owned(),
        client_id: client_id.to_owned(),
    })
}

fn storage_path(file: &media_files::Model, roots: &HashMap<Uuid, String>) -> Option<String> {
    let lp = file.library_path_id?.0;
    let rel = file.relative_path.as_deref()?;
    let root = roots.get(&lp)?;
    Some(dirs::join_storage(root, rel))
}

/// The provider identity a parked import candidate is stamped with
/// (`ImportCandidates.Store.provider_identity/1`), in Elixir's clause order: a
/// source agrees with its own id first, then either source stands alone, and
/// only then does whichever id exists decide.
#[allow(clippy::similar_names, reason = "TMDB and TVDB ids")]
fn provider_identity(
    metadata_source: Option<&str>,
    tmdb_id: Option<i32>,
    tvdb_id: Option<i32>,
) -> (Option<String>, Option<String>) {
    match metadata_source {
        // `{metadata_source: :tmdb, tmdb_id: id}` before `{metadata_source: :tmdb}`:
        // the source sets the type and only its own id is used, even when the
        // other provider's id is present.
        Some("tmdb") => (Some("tmdb".into()), tmdb_id.map(|id| id.to_string())),
        Some("tvdb") => (Some("tvdb".into()), tvdb_id.map(|id| id.to_string())),
        // `{tvdb_id: id}` before `{tmdb_id: id}`: whichever id exists decides.
        _ => match (tvdb_id, tmdb_id) {
            (Some(id), _) => (Some("tvdb".into()), Some(id.to_string())),
            (None, Some(id)) => (Some("tmdb".into()), Some(id.to_string())),
            (None, None) => (None, None),
        },
    }
}

fn movie_parsed_info(absolute: &str, item_type: &str) -> String {
    let parsed = parse_with_path(absolute);
    let mut info = Map::new();
    info.insert("season".into(), json!(parsed.season));
    info.insert("episodes".into(), json!(parsed.episodes));
    info.insert("is_extra".into(), json!(parsed.is_extra));
    info.insert("is_sample".into(), json!(parsed.is_sample));
    info.insert("is_trailer".into(), json!(parsed.is_trailer));
    info.insert("type".into(), json!(item_type));
    Value::Object(info).to_string()
}

fn episode_parsed_info(season: i32, episode: i32, item_type: &str) -> String {
    json!({
        "season": season,
        "episodes": [episode],
        "type": item_type,
    })
    .to_string()
}

#[allow(clippy::too_many_arguments, reason = "transaction parking helper")]
async fn upsert_candidate(
    txn: &sea_orm::DatabaseTransaction,
    item: &media_items::Model,
    file: &media_files::Model,
    root: Option<&str>,
    parsed_info: String,
    now: UtcSeconds,
) -> Result<(), mydia_db::DbError> {
    let Some(library_path_id) = file.library_path_id else {
        return Ok(());
    };
    let Some(relative_path) = file.relative_path.as_deref() else {
        return Ok(());
    };
    let absolute = match root {
        Some(root) => dirs::join_storage(root, relative_path),
        None => relative_path.to_owned(),
    };
    let library_root = root.unwrap_or("");
    let anchor = anchor_for(&absolute, library_root);
    let (provider_type, provider_id) =
        provider_identity(item.metadata_source.as_deref(), item.tmdb_id, item.tvdb_id);
    let existing = import_candidates::Entity::find()
        .filter(import_candidates::Column::LibraryPathId.eq(library_path_id))
        .filter(import_candidates::Column::RelativePath.eq(relative_path))
        .one(txn)
        .await?;
    if let Some(row) = existing {
        let mut am = row.into_active_model();
        am.anchor_key = Set(anchor.cluster_key);
        am.size = Set(file.size);
        am.provider_type = Set(provider_type);
        am.provider_id = Set(provider_id);
        am.title = Set(Some(item.title.clone()));
        am.year = Set(item.year);
        am.media_type = Set(Some(item.r#type.clone()));
        am.parsed_info = Set(Some(parsed_info));
        am.dismissed_at = Set(Some(now));
        am.queued_op = Set(None);
        am.queued_at = Set(None);
        am.queue_error = Set(None);
        am.returned_at = Set(None);
        am.updated_at = Set(now);
        am.update(txn).await?;
    } else {
        let model = import_candidates::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            library_path_id: Set(library_path_id),
            relative_path: Set(relative_path.to_owned()),
            anchor_key: Set(anchor.cluster_key),
            size: Set(file.size),
            mtime: Set(None),
            parsed_info: Set(Some(parsed_info)),
            provider_type: Set(provider_type),
            provider_id: Set(provider_id),
            title: Set(Some(item.title.clone())),
            year: Set(item.year),
            media_type: Set(Some(item.r#type.clone())),
            confidence: Set(None),
            attempts: Set(0),
            last_error: Set(None),
            next_retry_at: Set(None),
            dismissed_at: Set(Some(now)),
            discovered_at: Set(file.inserted_at),
            inserted_at: Set(now),
            updated_at: Set(now),
            queued_op: Set(None),
            queued_at: Set(None),
            queue_error: Set(None),
            returned_at: Set(None),
        };
        model.insert(txn).await?;
    }
    Ok(())
}

impl Library {
    /// `Mydia.Media.in_use?/2`: whether anything other than `user_id`'s own
    /// bookkeeping depends on the item — a media file (a movie's directly or
    /// an episode's), a download, another user's progress, collection item or
    /// request.
    pub async fn in_use(&self, media_item_id: Uuid, user_id: Uuid) -> Result<bool, LibraryError> {
        let episode_ids: Vec<DbUuid> = episodes::Entity::find()
            .select_only()
            .column(episodes::Column::Id)
            .filter(episodes::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .into_tuple()
            .all(self.db.conn())
            .await?;

        let files = if episode_ids.is_empty() {
            Condition::all().add(media_files::Column::MediaItemId.eq(DbUuid(media_item_id)))
        } else {
            Condition::any()
                .add(media_files::Column::MediaItemId.eq(DbUuid(media_item_id)))
                .add(media_files::Column::EpisodeId.is_in(episode_ids.clone()))
        };
        if media_files::Entity::find()
            .filter(files)
            .limit(1)
            .one(self.db.conn())
            .await?
            .is_some()
        {
            return Ok(true);
        }
        if !episode_ids.is_empty()
            && media_file_episodes::Entity::find()
                .filter(media_file_episodes::Column::EpisodeId.is_in(episode_ids.clone()))
                .limit(1)
                .one(self.db.conn())
                .await?
                .is_some()
        {
            return Ok(true);
        }

        let episode_uuids: Vec<Uuid> = episode_ids.into_iter().map(|id| id.0).collect();
        if let Some(activity) = &self.activity
            && activity
                .references_item(media_item_id, &episode_uuids)
                .await
                .map_err(LibraryError::DownloadActivity)?
        {
            return Ok(true);
        }
        if let Some(watch) = &self.watch
            && watch
                .progress_by_others(user_id, media_item_id, &episode_uuids)
                .await
                .map_err(LibraryError::WatchState)?
        {
            return Ok(true);
        }
        if let Some(favorites) = &self.favorites
            && favorites
                .in_other_users_collection(user_id, media_item_id)
                .await
                .map_err(LibraryError::Favorites)?
        {
            return Ok(true);
        }
        if let Some(approver) = &self.request_auto_approver
            && approver
                .requested_by_others(user_id, media_item_id)
                .await
                .map_err(LibraryError::Requests)?
        {
            return Ok(true);
        }
        Ok(false)
    }

    /// Every file of an item and of its episodes, trashed ones included.
    async fn files_to_delete(
        &self,
        id: Uuid,
        episode_ids: &[DbUuid],
    ) -> Result<Vec<media_files::Model>, LibraryError> {
        let mut of_item = Condition::any().add(media_files::Column::MediaItemId.eq(DbUuid(id)));
        if !episode_ids.is_empty() {
            of_item = of_item.add(media_files::Column::EpisodeId.is_in(episode_ids.to_vec()));
        }
        Ok(media_files::Entity::find()
            .filter(of_item)
            .all(self.db.conn())
            .await?)
    }

    /// The roots of the libraries `files` are in, and the folders the item of
    /// these files has to itself unless something else is in them.
    async fn item_folders(
        &self,
        files: &[media_files::Model],
    ) -> Result<(HashMap<Uuid, String>, Vec<move_item::Folder>), LibraryError> {
        let libraries: Vec<Uuid> = files
            .iter()
            .filter_map(|f| f.library_path_id.map(|v| v.0))
            .collect();
        let roots = self.library_roots(&libraries).await?;
        let all_roots = self.all_library_roots().await?;
        let folders = move_item::folders_for(files, &roots, &all_roots);
        Ok((roots, folders))
    }

    /// `Mydia.Media.preview_disk_removal/1`: what deleting an item from disk
    /// would remove, without removing any of it. The delete checks every
    /// folder again.
    pub async fn preview_disk_removal(&self, id: Uuid) -> Result<DeletePreview, LibraryError> {
        let episode_ids: Vec<DbUuid> = episodes::Entity::find()
            .select_only()
            .column(episodes::Column::Id)
            .filter(episodes::Column::MediaItemId.eq(DbUuid(id)))
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let files = self.files_to_delete(id, &episode_ids).await?;
        let (roots, folders) = self.item_folders(&files).await?;
        let loose_files = files
            .iter()
            .filter(|f| f.trashed_at.is_none())
            .filter_map(|f| storage_path(f, &roots))
            .filter(|path| !folders.iter().any(|f| dirs::inside(path, &f.absolute)))
            .count();
        let mut preview = DeletePreview {
            loose_files: loose_files as u64,
            ..DeletePreview::default()
        };
        for folder in folders {
            let blockers = move_item::blockers(self, &folder, &files).await;
            if blockers.is_empty() {
                preview.remove.push(folder.absolute);
                continue;
            }
            preview.keep.push(KeptPreview {
                path: folder.absolute,
                holds: blockers
                    .into_iter()
                    .map(|blocker| FolderContent {
                        name: dirs::basename(&blocker.relative).to_owned(),
                        unreadable: blocker.unreadable,
                    })
                    .collect(),
            });
        }
        Ok(preview)
    }

    /// `Mydia.Media.delete_media_item/3`: delete the item (cascading its
    /// database rows) and, when `delete_files`, remove its files and empty
    /// folders from storage. With `delete_files` false its files are parked as
    /// dismissed import candidates instead.
    #[allow(
        clippy::too_many_lines,
        reason = "one deletion transaction plus post-commit disk removal"
    )]
    pub async fn delete_media_item(
        &self,
        id: Uuid,
        delete_files: bool,
        actor_type: &str,
        actor_id: &str,
    ) -> Result<DeleteMediaItemResult, LibraryError> {
        let item = media_items::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(LibraryError::NotFound)?;

        let item_eps = episodes::Entity::find()
            .filter(episodes::Column::MediaItemId.eq(DbUuid(id)))
            .all(self.db.conn())
            .await?;
        let episode_ids: Vec<DbUuid> = item_eps.iter().map(|e| e.id).collect();

        let planned_files = self.files_to_delete(id, &episode_ids).await?;

        let mut torrents: Vec<ClientTorrentRef> = Vec::new();
        let episode_uuids: Vec<Uuid> = episode_ids.iter().map(|e| e.0).collect();
        if let Some(activity) = &self.activity {
            match activity.client_torrents(id, &episode_uuids).await {
                Ok(from_downloads) => torrents.extend(from_downloads),
                Err(error) => {
                    tracing::warn!(
                        media_item_id = %id,
                        %error,
                        "Failed to read client torrents from downloads"
                    );
                }
            }
        }
        torrents.extend(planned_files.iter().filter_map(torrent_ref));
        // Elixir's `Enum.uniq(from_downloads ++ files)` keeps first-seen order.
        let mut seen: HashSet<ClientTorrentRef> = HashSet::new();
        torrents.retain(|torrent| seen.insert(torrent.clone()));

        let (roots, folders) = self.item_folders(&planned_files).await?;

        // Files linked to the show's episodes only through the join table
        // still belong to this show's parking pass (Elixir's
        // `demote_episode_files/2` reads the `episode.media_files` join).
        let mut park_file_ids: HashSet<Uuid> = HashSet::new();
        let mut parked_episode_of: HashMap<Uuid, (i32, i32)> = HashMap::new();
        if !delete_files && item.r#type == "tv_show" {
            let links: Vec<(DbUuid, DbUuid)> = media_file_episodes::Entity::find()
                .select_only()
                .column(media_file_episodes::Column::MediaFileId)
                .column(media_file_episodes::Column::EpisodeId)
                .filter(media_file_episodes::Column::EpisodeId.is_in(episode_ids.clone()))
                .into_tuple()
                .all(self.db.conn())
                .await?;
            for (file_id, episode_id) in links {
                if let Some(ep) = item_eps.iter().find(|e| e.id == episode_id) {
                    park_file_ids.insert(file_id.0);
                    parked_episode_of.insert(file_id.0, (ep.season_number, ep.episode_number));
                }
            }
        }

        let now = UtcSeconds::new(self.clock.now());
        // Elixir's `DiskRemoval.plan/1` reads the subtitle sidecars before the
        // deleting transaction (the rows cascade with the media files) but
        // removes nothing yet: `run/1` deletes them after the rows are gone,
        // and only for the videos that were removed from disk.
        let planned_paths: Vec<(Uuid, String)> = planned_files
            .iter()
            .filter_map(|file| Some((file.id.0, storage_path(file, &roots)?)))
            .collect();
        let mut planned_sidecars: Vec<PlannedSidecar> = Vec::new();
        if delete_files
            && !planned_paths.is_empty()
            && let Some(hook) = &self.subtitle_removal
        {
            match hook.plan_sidecars(&planned_paths).await {
                Ok(planned) => planned_sidecars = planned,
                Err(error) => tracing::warn!(%error, "Failed to plan subtitle sidecars"),
            }
        }
        let item_owned = item.clone();
        let eps_owned = item_eps.clone();
        let roots_owned = roots.clone();
        let open_episode_ids = episode_ids.clone();
        let torrent_removal = self.torrent_removal.clone();
        self.db
            .write_txn(move |txn| {
                Box::pin(async move {
                    // Episode files block the episodes' cascade delete
                    // (`media_files.episode_id` is ON DELETE NO ACTION).
                    if delete_files && !open_episode_ids.is_empty() {
                        media_files::Entity::delete_many()
                            .filter(media_files::Column::EpisodeId.is_in(open_episode_ids.clone()))
                            .exec(txn)
                            .await?;
                    }
                    if !delete_files {
                        if item_owned.r#type == "tv_show" {
                            let mut handled: HashSet<Uuid> = HashSet::new();
                            for ep in &eps_owned {
                                let ep_files = media_files::Entity::find()
                                    .filter(media_files::Column::EpisodeId.eq(ep.id))
                                    .all(txn)
                                    .await?;
                                for file in ep_files {
                                    if file.trashed_at.is_some() {
                                        continue;
                                    }
                                    handled.insert(file.id.0);
                                    let root = file
                                        .library_path_id
                                        .and_then(|lp| roots_owned.get(&lp.0))
                                        .map(String::as_str);
                                    let info = episode_parsed_info(
                                        ep.season_number,
                                        ep.episode_number,
                                        &item_owned.r#type,
                                    );
                                    upsert_candidate(txn, &item_owned, &file, root, info, now)
                                        .await?;
                                    media_files::Entity::delete_by_id(file.id).exec(txn).await?;
                                }
                            }
                            for file_id in &park_file_ids {
                                if handled.contains(file_id) {
                                    continue;
                                }
                                let Some(file) = media_files::Entity::find_by_id(DbUuid(*file_id))
                                    .one(txn)
                                    .await?
                                else {
                                    continue;
                                };
                                let Some((season, number)) = parked_episode_of.get(file_id) else {
                                    continue;
                                };
                                let root = file
                                    .library_path_id
                                    .and_then(|lp| roots_owned.get(&lp.0))
                                    .map(String::as_str);
                                let info =
                                    episode_parsed_info(*season, *number, &item_owned.r#type);
                                upsert_candidate(txn, &item_owned, &file, root, info, now).await?;
                                media_files::Entity::delete_by_id(file.id).exec(txn).await?;
                            }
                        } else {
                            let movie_files = media_files::Entity::find()
                                .filter(media_files::Column::MediaItemId.eq(DbUuid(id)))
                                .all(txn)
                                .await?;
                            for file in movie_files {
                                if file.trashed_at.is_some()
                                    || file.library_path_id.is_none()
                                    || file.relative_path.is_none()
                                {
                                    continue;
                                }
                                let root = file
                                    .library_path_id
                                    .and_then(|lp| roots_owned.get(&lp.0))
                                    .map(String::as_str);
                                let absolute = match root {
                                    Some(root) => dirs::join_storage(
                                        root,
                                        file.relative_path.as_deref().unwrap_or(""),
                                    ),
                                    None => file.relative_path.clone().unwrap_or_default(),
                                };
                                let info = movie_parsed_info(&absolute, &item_owned.r#type);
                                upsert_candidate(txn, &item_owned, &file, root, info, now).await?;
                                media_files::Entity::delete_by_id(file.id).exec(txn).await?;
                            }
                        }
                    }
                    // Elixir's `enqueue_client_removals/2`: the jobs are
                    // inserted inside the delete's transaction, so they run
                    // only if it commits and a failed enqueue aborts it.
                    if let Some(hook) = &torrent_removal
                        && !torrents.is_empty()
                    {
                        hook.enqueue_removals_in(txn, id, &episode_uuids, &torrents, delete_files)
                            .await
                            .map_err(|error| {
                                mydia_db::DbError::Query(sea_orm::DbErr::Custom(format!(
                                    "client torrent removal: {error}"
                                )))
                            })?;
                    }
                    media_items::Entity::delete_by_id(DbUuid(id))
                        .exec(txn)
                        .await?;
                    Ok(())
                })
            })
            .await
            .map_err(LibraryError::Db)?;

        self.events.publish(ActivityRecord {
            category: "media".into(),
            kind: "media_item.removed".into(),
            actor_type: Some(actor_type.to_owned()),
            actor_id: Some(actor_id.to_owned()),
            resource_type: Some("media_item".into()),
            resource_id: Some(id),
            severity: Severity::Info,
            metadata: json!({
                "title": item.title,
                "media_type": item.r#type,
            }),
        });

        crate::posters::store::delete(&self.generated_base, item.poster_override.as_deref()).await;

        let mut result = DeleteMediaItemResult::default();
        if !delete_files {
            return Ok(result);
        }

        let storage = self.storage();
        let mut removed_paths: Vec<(Uuid, String)> = Vec::new();
        for file in &planned_files {
            let Some(path) = storage_path(file, &roots) else {
                result.files_failed += 1;
                continue;
            };
            match storage.at(&path).await {
                Ok(source) => match source.delete().await {
                    Ok(()) => {
                        result.files_deleted += 1;
                        let nfo = nfo_path_for(&path);
                        if let Ok(nfo_source) = storage.at(&nfo).await
                            && let Err(error) = nfo_source.delete().await
                            && !error.is_not_found()
                        {
                            tracing::warn!(path = %nfo, %error, "Failed to delete NFO sidecar");
                        }
                        removed_paths.push((file.id.0, path.clone()));
                    }
                    Err(error) if error.is_not_found() => {
                        result.files_deleted += 1;
                        removed_paths.push((file.id.0, path.clone()));
                    }
                    Err(error) => {
                        tracing::warn!(path = %path, %error, "Failed to delete media file");
                        result.files_failed += 1;
                    }
                },
                Err(error) => {
                    tracing::warn!(path = %path, %error, "Failed to resolve media file for delete");
                    result.files_failed += 1;
                }
            }
        }

        // `DiskRemoval.run/1`: subtitles go with the videos that were removed,
        // after the rows are gone; a video that stays keeps its subtitles.
        if let Some(hook) = &self.subtitle_removal {
            let removed: HashSet<Uuid> = removed_paths.iter().map(|(id, _)| *id).collect();
            let sidecars: Vec<PlannedSidecar> = planned_sidecars
                .into_iter()
                .filter(|sidecar| removed.contains(&sidecar.media_file_id))
                .collect();
            if !sidecars.is_empty()
                && let Err(error) = hook.remove_sidecars(&sidecars).await
            {
                tracing::warn!(%error, "Failed to remove subtitle sidecars");
            }
        }

        for folder in folders {
            match move_item::finish_folder(self, &folder).await {
                move_item::FolderFinish::Removed => {
                    result.folders_removed.push(folder.absolute);
                }
                move_item::FolderFinish::KeptBlocked => {
                    result.folders_kept.push(folder.absolute);
                }
                move_item::FolderFinish::KeptError(reason) => {
                    result.folder_errors.push((folder.absolute.clone(), reason));
                    result.folders_kept.push(folder.absolute);
                }
                move_item::FolderFinish::Absent => {}
            }
        }

        // `DiskRemoval.prune_after/1`: a folder that is not the item's own
        // (a season of a kept show, the old folder of a file that went
        // missing) goes too once the deletes left it empty.
        for file in &planned_files {
            if let Some((_, path)) = removed_paths.iter().find(|(id, _)| *id == file.id.0)
                && let Some(root) = file.library_path_id.and_then(|lp| roots.get(&lp.0))
                && let Some((dir, _)) = path.rsplit_once('/')
            {
                dirs::prune_empty(dir, root).await;
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::provider_identity;

    /// `ImportCandidates.Store.provider_identity/1`'s clauses in Elixir's
    /// order: a source with its own id, then a source alone, then whichever id
    /// exists. A `tmdb` source without a `tmdb_id` answers `("tmdb", nil)` even
    /// when a `tvdb_id` is present.
    #[test]
    #[allow(clippy::similar_names, reason = "TMDB and TVDB ids")]
    fn provider_identity_matches_elixir_clause_order() {
        let tmdb = |source: Option<&str>, tmdb_id, tvdb_id| {
            assert_eq!(
                provider_identity(source, tmdb_id, tvdb_id),
                (Some("tmdb".to_owned()), Some("100".to_owned()))
            );
        };
        let tvdb = |source: Option<&str>, tmdb_id, tvdb_id| {
            assert_eq!(
                provider_identity(source, tmdb_id, tvdb_id),
                (Some("tvdb".to_owned()), Some("200".to_owned()))
            );
        };

        // A source agreeing with its own id wins, whatever else is stored.
        tmdb(Some("tmdb"), Some(100), Some(200));
        tmdb(Some("tmdb"), Some(100), None);
        tvdb(Some("tvdb"), Some(100), Some(200));
        tvdb(Some("tvdb"), None, Some(200));

        // A source alone keeps its type and carries no id, even when the other
        // provider's id is present (GAP-46).
        assert_eq!(
            provider_identity(Some("tmdb"), None, Some(200)),
            (Some("tmdb".to_owned()), None)
        );
        assert_eq!(
            provider_identity(Some("tvdb"), Some(100), None),
            (Some("tvdb".to_owned()), None)
        );
        assert_eq!(
            provider_identity(Some("tmdb"), None, None),
            (Some("tmdb".to_owned()), None)
        );
        assert_eq!(
            provider_identity(Some("tvdb"), None, None),
            (Some("tvdb".to_owned()), None)
        );

        // With no recognised source, whichever id exists decides; tvdb first.
        tvdb(None, Some(100), Some(200));
        tvdb(None, None, Some(200));
        tmdb(None, Some(100), None);
        tmdb(Some("imdb"), Some(100), None);
        assert_eq!(provider_identity(None, None, None), (None, None));
    }
}

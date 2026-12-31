//! `Mydia.Library.DownloadImports`: the media files a download imported and
//! the re-match destination rules (`Mydia.Library.TargetResolver` +
//! `MediaFile.library_type_compatible?/3`).

use std::collections::{HashMap, HashSet};

use mydia_db::dialect::json_text;
use mydia_db::types::DbUuid;
use sea_orm::sea_query::{Condition, Expr, ExprTrait as _};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _};
use uuid::Uuid;

use crate::entities::{episodes, media_files, media_items};
use crate::hooks::LibraryPathData;
use crate::{Library, LibraryError};

/// `MediaFile.library_type_compatible?/3`: whether a library path type can
/// hold a media item of `media_item_type` with (or without) an episode.
/// `has_episode` true means the file belongs to an episode, so a movies-only
/// library refuses it; a `series` library refuses a movie item; `mixed`
/// holds anything.
#[must_use]
pub fn library_type_compatible(
    library_type: &str,
    media_item_type: Option<&str>,
    has_episode: bool,
) -> bool {
    match library_type {
        "movies" => !has_episode,
        "series" => media_item_type != Some("movie"),
        // `mixed` (and unknown) library types hold anything.
        _ => true,
    }
}

/// Where a re-match destination resolution ended (`TargetResolver.resolve/2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RematchDestination {
    /// A compatible library path for the new target.
    Found(LibraryPathData),
    /// The media item is missing and no destination resolves.
    NoLibraryPath,
    /// The resolved library's type cannot hold the target
    /// (`MediaFile.library_type_compatible?/3`).
    LibraryTypeMismatch,
}

async fn imported_file_download_ids(
    lib: &Library,
    download_ids: &[Uuid],
) -> Result<Vec<Option<Uuid>>, LibraryError> {
    if download_ids.is_empty() {
        return Ok(Vec::new());
    }
    let values: Vec<String> = download_ids.iter().map(Uuid::to_string).collect();
    let expr = json_text(
        lib.db.backend(),
        Expr::col((media_files::Entity, media_files::Column::Metadata)),
        &["imported_from_download_id"],
    )
    .is_in(values);
    let rows: Vec<(DbUuid, Option<String>)> = media_files::Entity::find()
        .select_only()
        .column(media_files::Column::Id)
        .column(media_files::Column::Metadata)
        .filter(media_files::Column::TrashedAt.is_null())
        .filter(expr)
        .into_tuple()
        .all(lib.db.conn())
        .await?;
    Ok(rows
        .into_iter()
        .map(|(_, metadata)| {
            metadata
                .as_deref()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
                .and_then(|value| {
                    value
                        .get("imported_from_download_id")
                        .and_then(serde_json::Value::as_str)
                        .and_then(|id| Uuid::parse_str(id).ok())
                })
        })
        .collect())
}

impl Library {
    /// `DownloadImports.torrent_already_imported?/2`: whether any media file
    /// carries this client torrent as its download provenance
    /// (`metadata.download_client` and `metadata.download_client_id`).
    pub async fn torrent_already_imported(
        &self,
        client_name: &str,
        client_id: &str,
    ) -> Result<bool, LibraryError> {
        let backend = self.db.backend();
        let metadata = || Expr::col((media_files::Entity, media_files::Column::Metadata));
        let found = media_files::Entity::find()
            .filter(json_text(backend, metadata(), &["download_client"]).eq(client_name))
            .filter(json_text(backend, metadata(), &["download_client_id"]).eq(client_id))
            .one(self.db.conn())
            .await?;
        Ok(found.is_some())
    }

    /// `DownloadImports.imported_torrent_pairs/1`: the subset of the given
    /// `(download_client, download_client_id)` pairs that any media file
    /// carries as provenance, in chunks of 100 pairs per query.
    pub async fn imported_torrent_pairs(
        &self,
        pairs: &[(String, String)],
    ) -> Result<HashSet<(String, String)>, LibraryError> {
        self.torrent_pairs_among(pairs, Condition::all()).await
    }

    /// As [`imported_torrent_pairs`](Self::imported_torrent_pairs), counting
    /// only files that are not in the trash.
    pub async fn torrent_pairs_with_live_files(
        &self,
        pairs: &[(String, String)],
    ) -> Result<HashSet<(String, String)>, LibraryError> {
        let live = Condition::all().add(media_files::Column::TrashedAt.is_null());
        self.torrent_pairs_among(pairs, live).await
    }

    async fn torrent_pairs_among(
        &self,
        pairs: &[(String, String)],
        scope: Condition,
    ) -> Result<HashSet<(String, String)>, LibraryError> {
        let backend = self.db.backend();
        let metadata = || Expr::col((media_files::Entity, media_files::Column::Metadata));
        let mut unique: Vec<&(String, String)> = Vec::with_capacity(pairs.len());
        let mut seen: HashSet<&(String, String)> = HashSet::with_capacity(pairs.len());
        for pair in pairs {
            if seen.insert(pair) {
                unique.push(pair);
            }
        }
        let mut found = HashSet::new();
        for chunk in unique.chunks(100) {
            let wanted: HashSet<&(String, String)> = chunk.iter().copied().collect();
            let mut condition = Condition::any();
            for (client_name, client_id) in chunk {
                condition = condition.add(
                    json_text(backend, metadata(), &["download_client"])
                        .eq(client_name.as_str())
                        .and(
                            json_text(backend, metadata(), &["download_client_id"])
                                .eq(client_id.as_str()),
                        ),
                );
            }
            let rows: Vec<Option<String>> = media_files::Entity::find()
                .select_only()
                .column(media_files::Column::Metadata)
                .filter(condition)
                .filter(scope.clone())
                .into_tuple()
                .all(self.db.conn())
                .await?;
            for raw in rows.into_iter().flatten() {
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
                    continue;
                };
                let pair = (
                    value
                        .get("download_client")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    value
                        .get("download_client_id")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                );
                if wanted.contains(&pair) {
                    found.insert(pair);
                }
            }
        }
        Ok(found)
    }

    /// `DownloadImports.list_media_files_for_download/1`: the untrashed
    /// `media_files` ids whose `metadata.imported_from_download_id` is
    /// `download_id`.
    pub async fn list_media_files_for_download(
        &self,
        download_id: Uuid,
    ) -> Result<Vec<Uuid>, LibraryError> {
        let expr = json_text(
            self.db.backend(),
            Expr::col((media_files::Entity, media_files::Column::Metadata)),
            &["imported_from_download_id"],
        )
        .eq(download_id.to_string());
        let rows: Vec<DbUuid> = media_files::Entity::find()
            .select_only()
            .column(media_files::Column::Id)
            .filter(media_files::Column::TrashedAt.is_null())
            .filter(expr)
            .into_tuple()
            .all(self.db.conn())
            .await?;
        Ok(rows.into_iter().map(|id| id.0).collect())
    }

    /// Whether the file imported by `download_id` belongs to the given title: to
    /// the episode when one is named, else to the movie, or to any episode of
    /// the show. `None` unless the import left exactly one file.
    pub async fn imported_file_is_at(
        &self,
        download_id: Uuid,
        media_item_id: Option<Uuid>,
        episode_id: Option<Uuid>,
    ) -> Result<Option<bool>, LibraryError> {
        let ids = self.list_media_files_for_download(download_id).await?;
        let [id] = ids.as_slice() else {
            return Ok(None);
        };
        let Some(file) = media_files::Entity::find_by_id(DbUuid(*id))
            .one(self.db.conn())
            .await?
        else {
            return Ok(None);
        };
        if episode_id.is_some() {
            return Ok(Some(file.episode_id.map(|id| id.0) == episode_id));
        }
        let item = match file.episode_id {
            Some(id) => episodes::Entity::find_by_id(id)
                .one(self.db.conn())
                .await?
                .map(|episode| episode.media_item_id),
            None => file.media_item_id,
        };
        Ok(Some(item.map(|id| id.0) == media_item_id))
    }

    /// Whether this release brought the item an extra and no film: a file
    /// imported as the film, then marked by its length or by the operator, and
    /// no other that is still known, trashed ones included. A file is the
    /// release's when one of `download_ids` imported it, or by its torrent once
    /// the download row is gone. Extras found by the scanner (trailers and the
    /// like) do not count.
    pub async fn release_left_only_extras(
        &self,
        media_item_id: Uuid,
        download_ids: &[Uuid],
        info_hash: Option<&str>,
    ) -> Result<bool, LibraryError> {
        let provenance = |key| {
            json_text(
                self.db.backend(),
                Expr::col((media_files::Entity, media_files::Column::Metadata)),
                &[key],
            )
        };
        let hashes = info_hash
            .into_iter()
            .flat_map(|hash| [hash.to_ascii_lowercase(), hash.to_ascii_uppercase()]);
        let files: Vec<(Option<String>, Option<String>)> = media_files::Entity::find()
            .select_only()
            .column(media_files::Column::ExtraKind)
            .column(media_files::Column::ExtraSource)
            .filter(media_files::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .filter(
                provenance("imported_from_download_id")
                    .is_in(download_ids.iter().map(Uuid::to_string))
                    .or(provenance("download_client_id").is_in(hashes)),
            )
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let demoted = |source: Option<&str>| matches!(source, Some("duration" | "operator"));
        Ok(files.iter().all(|(kind, _)| kind.is_some())
            && files.iter().any(|(_, source)| demoted(source.as_deref())))
    }

    /// Of `episode_ids`, those without a file of their own, in the order given.
    pub async fn episodes_without_file(
        &self,
        episode_ids: &[Uuid],
    ) -> Result<Vec<Uuid>, LibraryError> {
        let mut have = self.episodes_with_version_file(episode_ids).await?;
        let keys = episode_ids.iter().copied().map(DbUuid);
        let direct: Vec<Option<DbUuid>> = media_files::Entity::find()
            .select_only()
            .column(media_files::Column::EpisodeId)
            .filter(media_files::Column::TrashedAt.is_null())
            .filter(media_files::Column::ExtraKind.is_null())
            .filter(media_files::Column::EpisodeId.is_in(keys))
            .into_tuple()
            .all(self.db.conn())
            .await?;
        have.extend(direct.into_iter().flatten().map(|id| id.0));
        Ok(episode_ids
            .iter()
            .copied()
            .filter(|id| !have.contains(id))
            .collect())
    }

    /// `DownloadImports.count_imported_files_by_download/1`: untrashed
    /// imported files per download id. Downloads with no imported files are
    /// absent from the map.
    pub async fn count_imported_files_by_download(
        &self,
        download_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, usize>, LibraryError> {
        let mut counts = HashMap::new();
        for id in imported_file_download_ids(self, download_ids)
            .await?
            .into_iter()
            .flatten()
        {
            *counts.entry(id).or_insert(0) += 1;
        }
        Ok(counts)
    }

    /// `Queue.Rematch.rematch_imported_download/3`'s destination check:
    /// `Mydia.Library.TargetResolver.resolve(media_item)` (no download
    /// override) then `MediaFile.library_type_compatible?/3` against the new
    /// target's type and whether an episode was named.
    pub async fn rematch_destination(
        &self,
        media_item_id: Option<Uuid>,
        episode_id: Option<Uuid>,
    ) -> Result<RematchDestination, LibraryError> {
        let Some(media_item_id) = media_item_id else {
            return Ok(RematchDestination::NoLibraryPath);
        };
        let Some(item) = media_items::Entity::find_by_id(DbUuid(media_item_id))
            .one(self.db.conn())
            .await?
        else {
            return Ok(RematchDestination::NoLibraryPath);
        };
        let Some(library_path) = self.resolve_target_library_path(&item).await? else {
            return Ok(RematchDestination::NoLibraryPath);
        };
        if !library_type_compatible(
            &library_path.r#type,
            Some(item.r#type.as_str()),
            episode_id.is_some(),
        ) {
            return Ok(RematchDestination::LibraryTypeMismatch);
        }
        Ok(RematchDestination::Found(library_path))
    }
}

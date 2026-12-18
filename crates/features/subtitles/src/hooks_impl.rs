//! [`SubtitleTracks`], the hook through which `library`'s player GraphQL
//! lists tracks and reads their bodies.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use mydia_db::types::DbUuid;
use mydia_library::PlayableFile;
use mydia_library::hooks::{
    SidecarReconcileFile, SidecarTally, SubtitleRemoval, SubtitleTrackData, SubtitleTracks,
};
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _};
use uuid::Uuid;

use crate::Subtitles;
use crate::entities::subtitles;
use crate::format::Fmt;
use crate::tracks::Track;

pub(crate) fn data(track: &Track) -> SubtitleTrackData {
    SubtitleTrackData {
        track_id: track.track_id.to_string(),
        language: track.language.clone(),
        title: track.title.clone(),
        format: track.format.clone(),
        embedded: track.embedded,
        deliverable: track.deliverable,
        forced: track.forced,
        hearing_impaired: track.hearing_impaired,
    }
}

#[async_trait]
impl SubtitleTracks for Subtitles {
    async fn tracks(
        &self,
        files: &[PlayableFile],
    ) -> Result<HashMap<Uuid, Vec<SubtitleTrackData>>, String> {
        let ids: Vec<Uuid> = files.iter().map(|f| f.id).collect();
        let external = self
            .external_by_file(&ids)
            .await
            .map_err(|e| e.to_string())?;
        let mut out: HashMap<Uuid, Vec<SubtitleTrackData>> = HashMap::new();
        for file in files {
            let mut list: Vec<SubtitleTrackData> =
                self.embedded_tracks(file).await.iter().map(data).collect();
            list.extend(
                external
                    .iter()
                    .filter(|(id, _)| *id == file.id)
                    .map(|(_, track)| data(track)),
            );
            out.insert(file.id, list);
        }
        Ok(out)
    }

    async fn external(
        &self,
        media_file_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<SubtitleTrackData>>, String> {
        let rows = self
            .external_by_file(media_file_ids)
            .await
            .map_err(|e| e.to_string())?;
        let mut out: HashMap<Uuid, Vec<SubtitleTrackData>> =
            media_file_ids.iter().map(|id| (*id, Vec::new())).collect();
        for (id, track) in &rows {
            out.entry(*id).or_default().push(data(track));
        }
        Ok(out)
    }

    async fn content(&self, file: &PlayableFile, track_id: &str, format: &str) -> Option<String> {
        let format = Fmt::parse(format).ok()?;
        match self.deliver(file, track_id, format).await {
            Ok(body) => Some(body),
            Err(error) => {
                tracing::debug!(%error, file_id = %file.id, track_id, "subtitle body unavailable");
                None
            }
        }
    }

    async fn tracked_paths(&self, paths: &[String]) -> Result<HashSet<String>, String> {
        let mut tracked = HashSet::new();
        for chunk in paths.chunks(500) {
            let rows: Vec<String> = subtitles::Entity::find()
                .select_only()
                .column(subtitles::Column::FilePath)
                .filter(subtitles::Column::FilePath.is_in(chunk.iter().cloned()))
                .into_tuple()
                .all(self.db.conn())
                .await
                .map_err(|error| error.to_string())?;
            tracked.extend(rows);
        }
        Ok(tracked)
    }

    async fn repoint_paths(
        &self,
        media_file_id: Option<Uuid>,
        from_path: &str,
        to_path: &str,
    ) -> Result<(), String> {
        let mut query = subtitles::Entity::update_many()
            .col_expr(subtitles::Column::FilePath, Expr::value(to_path.to_owned()))
            .filter(subtitles::Column::FilePath.eq(from_path));
        if let Some(media_file_id) = media_file_id {
            query = query.filter(subtitles::Column::MediaFileId.eq(DbUuid(media_file_id)));
        }
        query
            .exec(self.db.conn())
            .await
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    async fn reconcile_sidecars(
        &self,
        files: &[SidecarReconcileFile],
    ) -> Result<SidecarTally, String> {
        crate::sidecars::reconcile(self, files).await
    }
}

fn stored_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// `Mydia.Media.DiskRemoval.run/1`'s subtitle removal: only rows whose
/// sidecar sits in the same directory as the removed video are deleted, with
/// their stored offsets and their bytes (local or `s3://`).
#[async_trait]
impl SubtitleRemoval for Subtitles {
    async fn remove_sidecars(&self, files: &[(Uuid, String)]) -> Result<(), String> {
        for (media_file_id, video_path) in files {
            let dir = stored_dir(video_path);
            let rows = subtitles::Entity::find()
                .filter(subtitles::Column::MediaFileId.eq(DbUuid(*media_file_id)))
                .all(self.db.conn())
                .await
                .map_err(|error| error.to_string())?;
            for row in rows {
                if stored_dir(&row.file_path) != dir {
                    continue;
                }
                if let Err(error) = self
                    .delete_offset_for_track(*media_file_id, &row.id.0.to_string())
                    .await
                {
                    tracing::debug!(
                        media_file_id = %media_file_id,
                        subtitle_id = %row.id.0,
                        %error,
                        "Could not delete subtitle track settings for removed sidecar"
                    );
                }
                if let Err(error) = delete_sidecar_path(self, &row.file_path).await {
                    tracing::warn!(
                        path = %row.file_path,
                        %error,
                        "Failed to delete subtitle file"
                    );
                }
                if let Err(error) = subtitles::Entity::delete_by_id(row.id)
                    .exec(self.db.conn())
                    .await
                {
                    tracing::warn!(
                        subtitle_id = %row.id.0,
                        %error,
                        "Could not delete removed subtitle row"
                    );
                }
            }
        }
        Ok(())
    }
}

async fn delete_sidecar_path(service: &Subtitles, path: &str) -> Result<(), String> {
    use mydia_library::storage::StorageErrorKind;
    if path.starts_with("s3://") {
        let storage = service.storage().ok_or("storage unavailable")?;
        match storage.at(path).await {
            Ok(source) => match source.delete().await {
                Ok(())
                | Err(mydia_library::storage::StorageError {
                    kind: StorageErrorKind::NotFound,
                    ..
                }) => Ok(()),
                Err(error) => Err(error.to_string()),
            },
            Err(error) if error.is_not_found() => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    } else {
        match tokio::fs::remove_file(path).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }
}

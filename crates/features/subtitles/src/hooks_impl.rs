//! [`SubtitleTracks`], the hook through which `library`'s player GraphQL
//! lists tracks and reads their bodies.

use std::collections::HashMap;

use async_trait::async_trait;
use mydia_library::PlayableFile;
use mydia_library::hooks::{SubtitleTrackData, SubtitleTracks};
use uuid::Uuid;

use crate::Subtitles;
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
}

//! Stored timing corrections (`Mydia.Subtitles.TrackSettings`).

use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::sea_query::OnConflict;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _, Set};
use uuid::Uuid;

use crate::Subtitles;
use crate::entities::subtitle_track_settings as settings;
use crate::error::SubtitlesError;

/// Ten minutes either way (`TrackSetting.@max_offset_ms`).
pub const MAX_OFFSET_MS: i32 = 600_000;

impl Subtitles {
    /// Every stored correction of a file as `(track_ref, offset_ms)`, sorted
    /// by `track_ref`.
    pub async fn offsets(&self, file_id: Uuid) -> Result<Vec<(String, i32)>, SubtitlesError> {
        let rows = settings::Entity::find()
            .filter(settings::Column::MediaFileId.eq(DbUuid(file_id)))
            .order_by_asc(settings::Column::TrackRef)
            .all(self.db.conn())
            .await?;
        let mut out: Vec<(String, i32)> = rows
            .into_iter()
            .map(|r| (r.track_ref, r.offset_ms))
            .collect();
        // Sort in Rust as well: the database's collation is not Elixir's byte order.
        out.sort();
        Ok(out)
    }

    /// `TrackSettings.delete_for_track/2`: removes the stored correction for
    /// one track (`:ok` even when none exists).
    pub(crate) async fn delete_offset_for_track(
        &self,
        media_file_id: Uuid,
        track_ref: &str,
    ) -> Result<(), SubtitlesError> {
        settings::Entity::delete_many()
            .filter(settings::Column::MediaFileId.eq(DbUuid(media_file_id)))
            .filter(settings::Column::TrackRef.eq(track_ref))
            .exec(self.db.conn())
            .await?;
        Ok(())
    }

    /// Stores a correction, replacing any previous value for the track. The
    /// caller has checked that the file exists and who may write.
    /// Out-of-range values and a blank `track_ref` are
    /// [`SubtitlesError::Invalid`] with the changeset's text.
    pub async fn set_offset(
        &self,
        file_id: Uuid,
        track_ref: &str,
        offset_ms: i32,
    ) -> Result<(String, i32), SubtitlesError> {
        if track_ref.is_empty() {
            return Err(SubtitlesError::Invalid("track_ref: can't be blank".into()));
        }
        if offset_ms > MAX_OFFSET_MS {
            return Err(SubtitlesError::Invalid(format!(
                "offset_ms: must be less than or equal to {MAX_OFFSET_MS}"
            )));
        }
        if offset_ms < -MAX_OFFSET_MS {
            return Err(SubtitlesError::Invalid(format!(
                "offset_ms: must be greater than or equal to -{MAX_OFFSET_MS}"
            )));
        }
        let now = UtcSeconds::new(self.clock.now());
        let row = settings::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            media_file_id: Set(DbUuid(file_id)),
            track_ref: Set(track_ref.to_owned()),
            offset_ms: Set(offset_ms),
            inserted_at: Set(now),
            updated_at: Set(now),
            resync_state: Set(None),
            resync_score: Set(None),
            resync_at: Set(None),
        };
        let result = settings::Entity::insert(row)
            .on_conflict(
                OnConflict::columns([settings::Column::MediaFileId, settings::Column::TrackRef])
                    .update_columns([settings::Column::OffsetMs, settings::Column::UpdatedAt])
                    .to_owned(),
            )
            .exec_without_returning(self.db.conn())
            .await;
        match result {
            Ok(_) => Ok((track_ref.to_owned(), offset_ms)),
            Err(err) if mydia_db::is_foreign_key_violation(&err) => Err(SubtitlesError::Invalid(
                "media_file_id: does not exist".into(),
            )),
            Err(err) => Err(err.into()),
        }
    }
}

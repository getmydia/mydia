//! Acts on a built-in torrent that reached the operator's seeding target and
//! met its tracker's terms (`Mydia.Downloads.BuiltIn.SeedingPolicy`).
//!
//! Pausing happens once: the row is stamped, so a torrent the operator
//! resumes is not paused again. With the remove action an imported row is
//! left to [`crate::client_removal`]; one removal would skip is paused.

use chrono::{DateTime, Utc};
use serde_json::json;

use super::config::SeedGoalAction;
use crate::Downloads;
use crate::error::DownloadsError;
use crate::model::DownloadView;
use crate::seeding_goal;
use crate::torrent_files::TorrentFilesError;

const STAMP: &str = "seeding_goal_reached_at";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedingOutcome {
    Paused,
    LeftToRemoval,
    Noop,
}

impl Downloads {
    /// # Errors
    ///
    /// The client's or the database's error; the next poll tries again.
    pub async fn apply_seeding_policy(
        &self,
        row: &DownloadView,
        now: DateTime<Utc>,
    ) -> Result<SeedingOutcome, TorrentFilesError> {
        let Some(target) = self.built_in.seeding_target() else {
            return Ok(SeedingOutcome::Noop);
        };
        let reached = seeding_goal::currently_seeding(row)
            && row
                .metadata
                .get(STAMP)
                .is_none_or(serde_json::Value::is_null)
            && seeding_goal::for_view(row, Some(target), now).is_some_and(|goal| goal.met);
        if !reached {
            return Ok(SeedingOutcome::Noop);
        }
        // What removal will pick up: imported, and without files it could not
        // match, which it skips.
        if target.action == SeedGoalAction::Remove
            && row.imported_at.is_some()
            && row.match_status.as_deref() != Some("unresolved_files")
        {
            return Ok(SeedingOutcome::LeftToRemoval);
        }
        let (Some(name), Some(client_id)) = (
            row.download_client.as_deref(),
            row.download_client_id.as_deref(),
        ) else {
            return Ok(SeedingOutcome::Noop);
        };
        let Some((config, adapter)) = self.client_for_name(name).await? else {
            return Err(DownloadsError::not_found("Download client").into());
        };
        adapter
            .pause_torrent(&self.adapter_config(&config), client_id)
            .await?;
        self.put_metadata_key(row.id, STAMP, json!(now.to_rfc3339()))
            .await?;
        Ok(SeedingOutcome::Paused)
    }
}

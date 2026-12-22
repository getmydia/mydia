//! The per-poll policies for built-in downloads, run by the download monitor
//! (`Mydia.Downloads.BuiltIn.Policies`). A failure is logged and never stops
//! the poll.

use chrono::{DateTime, Utc};

use crate::Downloads;
use crate::model::DownloadView;
use crate::settings::BUILT_IN_NAME;

const SELECTABLE: &[&str] = &["downloading", "paused", "checking", "queued"];

impl Downloads {
    pub(crate) async fn run_built_in_policies(&self, rows: &[DownloadView], now: DateTime<Utc>) {
        for row in rows
            .iter()
            .filter(|row| row.download_client.as_deref() == Some(BUILT_IN_NAME))
        {
            if row.in_client == Some(true)
                && SELECTABLE.contains(&row.status.as_str())
                && let Err(error) = self.apply_file_selection_policy(row).await
            {
                tracing::warn!(download_id = %row.id, %error, "Built-in file selection policy failed");
            }
            if let Err(error) = self.apply_seeding_policy(row, now).await {
                tracing::warn!(download_id = %row.id, %error, "Built-in seeding policy failed");
            }
        }
    }
}

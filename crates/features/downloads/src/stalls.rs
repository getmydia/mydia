//! What the downloads page says about a stalled download: when the monitor
//! gives up on it, and that it will not when the title has used up its
//! automatic rejections. Also the operator's "keep waiting".

use std::collections::HashMap;

use chrono::Duration;
use mydia_db::types::UtcMicros;
use mydia_indexers::backoff::SearchBackoffs;
use sea_orm::Set;
use uuid::Uuid;

use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::model::DownloadView;
use crate::service::Downloads;

/// `Settings.default_grace_minutes/0`: the grace of a client that is gone.
pub(crate) const DEFAULT_GRACE_MINUTES: i64 = 60;

/// `StallDetector.escalation_minutes/1`.
pub(crate) const fn escalation_minutes(grace_minutes: i64) -> i64 {
    grace_minutes * 3
}

fn soft_stalled(view: &DownloadView) -> bool {
    view.stalled_since.is_some()
        && view.import_failed_at.is_none()
        && view.completed_at.is_none()
        && view.imported_at.is_none()
}

impl Downloads {
    /// Sets `stall_deadline_at` and `auto_reject_capped` on the stalled rows
    /// of `views`; without one it reads nothing.
    pub(crate) async fn annotate_stalls(
        &self,
        views: &mut [DownloadView],
    ) -> Result<(), DownloadsError> {
        if !views.iter().any(soft_stalled) {
            return Ok(());
        }
        let grace: HashMap<String, i64> = self
            .list_client_configs()
            .await?
            .into_iter()
            .map(|config| {
                (
                    config.name,
                    i64::from(config.incomplete_grace_minutes.max(1)),
                )
            })
            .collect();
        let items: Vec<Uuid> = views
            .iter()
            .filter(|view| soft_stalled(view))
            .filter_map(|view| view.media_item_id)
            .collect();
        let capped = SearchBackoffs::new(self.db.clone())
            .with_failures(
                "auto_reject",
                &items,
                crate::settings::auto_reject_limit(&self.config.current()),
            )
            .await
            .map_err(|error| DownloadsError::internal(error.to_string()))?;
        for view in views.iter_mut().filter(|view| soft_stalled(view)) {
            let grace = view
                .download_client
                .as_ref()
                .and_then(|name| grace.get(name).copied())
                .unwrap_or(DEFAULT_GRACE_MINUTES);
            view.stall_deadline_at = view
                .stalled_since
                .map(|since| since + Duration::minutes(escalation_minutes(grace)));
            view.auto_reject_capped = view.media_item_id.is_some_and(|id| capped.contains(&id));
        }
        Ok(())
    }

    /// `DownloadsLive`'s `keep_waiting`: a snooze, not an opt-out. The download
    /// gets a full new grace and escalation window.
    pub async fn keep_waiting(
        &self,
        row: downloads::Model,
    ) -> Result<downloads::Model, DownloadsError> {
        let now = UtcMicros::new(self.now());
        self.update_download(row, |active| {
            active.stalled_since = Set(None);
            active.last_progress_at = Set(Some(now));
        })
        .await
    }
}

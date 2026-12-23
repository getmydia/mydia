//! Download lifecycle events published on the shared [`mydia_events::EventBus`]
//! for live UI refresh (Elixir's `"downloads"` `PubSub` topic:
//! `{:download_updated, id}`, plus the monitor's completion/failure and the
//! importer's success transitions).
//!
//! The activity feed keeps its own `download.*` records (`ActivityRecord`,
//! topic `activity.record`); these events are the lightweight invalidation
//! signals the SPA subscribes to on `GET /api/v1/events`.

use chrono::{DateTime, Utc};
use mydia_events::{Audience, Event};
use serde::Serialize;
use uuid::Uuid;

use crate::entities::downloads;

macro_rules! download_event {
    ($(#[$meta:meta])* $name:ident => $topic:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Serialize)]
        pub struct $name {
            pub download_id: Uuid,
            pub media_item_id: Option<Uuid>,
            pub episode_id: Option<Uuid>,
            pub title: String,
            pub download_client: Option<String>,
            pub download_client_id: Option<String>,
            pub status: String,
            pub error_message: Option<String>,
            pub imported_at: Option<DateTime<Utc>>,
        }

        impl $name {
            /// Build the event from a stored download row. `status` names the
            /// transition the event reports (`started`, `updated`, `removed`,
            /// `completed`, `failed`, `imported`).
            #[must_use]
            pub fn from_row(row: &downloads::Model, status: &str) -> Self {
                Self {
                    download_id: row.id.0,
                    media_item_id: row.media_item_id.as_ref().map(|id| id.0),
                    episode_id: row.episode_id.as_ref().map(|id| id.0),
                    title: row.title.clone(),
                    download_client: row.download_client.clone(),
                    download_client_id: row.download_client_id.clone(),
                    status: status.to_owned(),
                    error_message: row.error_message.clone(),
                    imported_at: row.imported_at.as_ref().map(|at| at.get()),
                }
            }

            #[must_use]
            pub fn with_error_message(mut self, message: impl Into<String>) -> Self {
                self.error_message = Some(message.into());
                self
            }
        }

        impl Event for $name {
            const TOPIC: &'static str = $topic;

            fn audience(&self) -> Audience {
                Audience::Everyone
            }
        }
    };
}

download_event!(
    /// A new download row was created (grab started).
    DownloadStarted => "download.started"
);
download_event!(
    /// A download row was created, updated or deleted.
    DownloadUpdated => "download.updated"
);
download_event!(
    /// The download monitor marked a download complete.
    DownloadCompleted => "download.completed"
);
download_event!(
    /// A download failed, went missing or was rejected by the monitor.
    DownloadFailed => "download.failed"
);
download_event!(
    /// The importer recorded a download as imported into the library.
    DownloadImported => "download.imported"
);

/// A manual grab's background task attached its optimistic row to a download
/// client (`Grabber.grab_async/2`'s `{:grab_completed, %{download_id: id}}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DownloadGrabCompleted {
    pub download_id: Uuid,
}

impl Event for DownloadGrabCompleted {
    const TOPIC: &'static str = "download.grab_completed";

    fn audience(&self) -> Audience {
        Audience::Everyone
    }
}

/// A manual grab's background task failed before the row reached a client
/// (`{:grab_failed, %{download_id: id, reason: reason}}`); the row carries
/// the same reason in `error_message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DownloadGrabFailed {
    pub download_id: Uuid,
    pub reason: String,
}

impl Event for DownloadGrabFailed {
    const TOPIC: &'static str = "download.grab_failed";

    fn audience(&self) -> Audience {
        Audience::Everyone
    }
}

/// A manual grab was refused as a duplicate and its optimistic row deleted
/// (`{:grab_duplicate, %{download_id: id, reason: reason}}`). `reason` is
/// `duplicate_download` or `already_have_files`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DownloadGrabDuplicate {
    pub download_id: Uuid,
    pub reason: String,
}

impl Event for DownloadGrabDuplicate {
    const TOPIC: &'static str = "download.grab_duplicate";

    fn audience(&self) -> Audience {
        Audience::Everyone
    }
}

/// The cached scan of torrents Mydia does not manage changed
/// (`ExternalTorrents`' `:external_torrents_updated` broadcast).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ExternalScanUpdated {}

impl Event for ExternalScanUpdated {
    const TOPIC: &'static str = "download.external_updated";

    fn audience(&self) -> Audience {
        Audience::Everyone
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;
    use mydia_db::types::DbUuid;
    use mydia_db::types::UtcSeconds;
    use mydia_events::EventBus;
    use uuid::Uuid;

    fn row(id: Uuid, media: Option<Uuid>) -> downloads::Model {
        let now = UtcSeconds::new(DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap());
        downloads::Model {
            id: DbUuid(id),
            media_item_id: media.map(DbUuid),
            episode_id: None,
            indexer: Some("idx".to_owned()),
            title: "Release".to_owned(),
            download_url: Some("magnet:?xt=urn:btih:x".to_owned()),
            download_client: Some("qbit".to_owned()),
            download_client_id: Some("hash".to_owned()),
            completed_at: None,
            error_message: None,
            metadata: None,
            inserted_at: now,
            updated_at: now,
            import_retry_count: Some(0),
            import_last_error: None,
            import_next_retry_at: None,
            import_failed_at: None,
            library_path_id: None,
            imported_at: None,
            match_status: None,
            last_progress_at: None,
            last_known_bytes: Some(0),
            bytes_pulled: None,
            import_failure_reason: None,
            import_reported_path: None,
            last_observed_at: None,
            stalled_since: None,
            content_checked_at: None,
            client_removed_at: None,
            removal_requested_at: None,
            removal_kind: None,
            removal_delete_files: false,
            removal_error: None,
            path_mapping_remote_prefix: None,
            path_mapping_local_prefix: None,
            path_mapping_searched_at: None,
        }
    }

    #[test]
    fn topics_and_audiences_match_the_slice_docs() {
        assert_eq!(DownloadStarted::TOPIC, "download.started");
        assert_eq!(DownloadUpdated::TOPIC, "download.updated");
        assert_eq!(DownloadCompleted::TOPIC, "download.completed");
        assert_eq!(DownloadFailed::TOPIC, "download.failed");
        assert_eq!(DownloadImported::TOPIC, "download.imported");
        assert_eq!(DownloadGrabCompleted::TOPIC, "download.grab_completed");
        assert_eq!(DownloadGrabFailed::TOPIC, "download.grab_failed");
        assert_eq!(DownloadGrabDuplicate::TOPIC, "download.grab_duplicate");
        let media = Uuid::new_v4();
        assert_eq!(
            DownloadStarted::from_row(&row(Uuid::new_v4(), Some(media)), "started").audience(),
            Audience::Everyone
        );
        assert_eq!(
            DownloadUpdated::from_row(&row(Uuid::new_v4(), None), "updated").audience(),
            Audience::Everyone
        );
    }

    #[tokio::test]
    async fn started_event_serializes_on_the_bus() {
        let bus = EventBus::new(4);
        let mut all = bus.subscribe_all();
        let id = Uuid::new_v4();
        let media = Uuid::new_v4();
        bus.publish(DownloadStarted::from_row(&row(id, Some(media)), "started"));
        let envelope = all.recv().await.unwrap();
        assert_eq!(envelope.topic, "download.started");
        assert_eq!(envelope.audience, Audience::Everyone);
        assert_eq!(envelope.payload["download_id"], id.to_string());
        assert_eq!(envelope.payload["media_item_id"], media.to_string());
        assert_eq!(envelope.payload["title"], "Release");
        assert_eq!(envelope.payload["status"], "started");
    }

    #[test]
    fn failure_event_carries_the_error_message() {
        let mut model = row(Uuid::new_v4(), None);
        model.error_message = Some("boom".to_owned());
        let event = DownloadFailed::from_row(&model, "failed");
        assert_eq!(event.error_message.as_deref(), Some("boom"));
        assert_eq!(event.status, "failed");
    }
}

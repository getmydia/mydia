//! `Mydia.Jobs.MediaServerLinkSeed`: seeds `media_server_user_links` from a
//! Jellyfin server's accounts, matching each account to a Mydia user by
//! username.

use mydia_http::AppState;
use mydia_jobs::{Job, Outcome, Unique, Worker, WorkerDef};
use serde_json::Value;

use crate::config::ServerConfig;
use crate::error::MediaServersError;
use crate::service::MediaServers;

/// `use Oban.Worker, queue: :integrations, max_attempts: 3, unique: [period: 120, keys: [:config_id]]`.
pub const MEDIA_SERVER_LINK_SEED: WorkerDef = WorkerDef::new("Mydia.Jobs.MediaServerLinkSeed")
    .queue("integrations")
    .max_attempts(3)
    .unique(Unique::new().period(120).keys(&["config_id"]));

/// The `connection_settings` key stamped after a seeding pass (the
/// historical name `20260812170000_backfill_plex_links_seeded_at` wrote).
pub const SEEDED_AT_KEY: &str = "plex_links_seeded_at";

/// Whether a seeding pass has already completed for this config.
pub fn seeded_before(config: &ServerConfig) -> bool {
    config.seeded_before()
}

/// Worker implementing `Mydia.Jobs.MediaServerLinkSeed`.
pub struct MediaServerLinkSeed {
    servers: MediaServers,
}

impl MediaServerLinkSeed {
    pub fn new(servers: MediaServers) -> Self {
        Self { servers }
    }

    pub fn from_state(state: &AppState) -> Self {
        Self {
            servers: MediaServers::from_state(state),
        }
    }
}

#[mydia_jobs::async_trait]
impl Worker for MediaServerLinkSeed {
    fn def(&self) -> &WorkerDef {
        &MEDIA_SERVER_LINK_SEED
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let Some(config_id) = job.arg("config_id").and_then(Value::as_str) else {
            return Outcome::Error("MediaServerLinkSeed: missing config_id".into());
        };
        let config = match self.servers.find_config(config_id).await {
            Ok(Some(config)) => config,
            // The config was deleted between enqueue and execution: terminal.
            Ok(None) => return Outcome::Ok,
            Err(err) => return Outcome::Error(err.to_string()),
        };
        if !seedable(&config) {
            return Outcome::Ok;
        }
        match self.servers.discover(&config).await {
            Ok(result) => {
                self.maybe_mark_seeded(&config).await;
                if result.linked.is_empty() {
                    if !result.already_mapped.is_empty() {
                        tracing::info!(
                            "Left {} existing mapping(s) alone on {}",
                            result.already_mapped.len(),
                            config.name
                        );
                    }
                    self.record_skip(&config, "no_matching_users").await;
                } else {
                    tracing::info!(
                        "Seeded {} user link(s) for {}",
                        result.linked.len(),
                        config.name
                    );
                    if let Err(err) = self.servers.enqueue_watched_sync_server(&config.id).await {
                        tracing::warn!("Could not queue watched sync after seeding: {err}");
                    }
                }
                Outcome::Ok
            }
            Err(err) => {
                self.record_skip(&config, "link_seeding_failed").await;
                Outcome::Error(describe(&err))
            }
        }
    }
}

fn seedable(config: &ServerConfig) -> bool {
    config.server_type == "jellyfin"
        && config.enabled
        && config
            .token
            .as_deref()
            .is_some_and(|token| !token.is_empty())
        && !config.read_only
        && config.watched_sync_enabled()
}

impl MediaServerLinkSeed {
    async fn maybe_mark_seeded(&self, config: &ServerConfig) {
        let iso = self.servers.iso_now();
        if let Err(err) = self
            .servers
            .update_connection_settings(config, |settings| {
                settings.insert(SEEDED_AT_KEY.to_owned(), Value::String(iso));
            })
            .await
        {
            tracing::warn!("Could not stamp link seeding for {}: {err}", config.name);
        }
    }

    async fn record_skip(&self, config: &ServerConfig, reason: &str) {
        if let Err(err) = self
            .servers
            .record_skip(&config.server_type, &config.id, None, reason)
            .await
        {
            tracing::warn!("Could not record link seeding skip: {err}");
        }
    }
}

fn describe(err: &MediaServersError) -> String {
    match err {
        MediaServersError::Client(client) => client.to_string(),
        other => format!("{other:?}"),
    }
}

//! `Mydia.Jobs.MediaServerWatchedSync`: individual, server and scheduler
//! modes of watched-status sync, including mapping-refresh claims and skip
//! bookkeeping.

use mydia_db::types::DbUuid;
use mydia_http::AppState;
use mydia_jobs::{Job, Outcome, Worker, WorkerDef};
use mydia_library::Library;
use mydia_streaming::playback::Playback;
use sea_orm::EntityTrait as _;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::config::ServerConfig;
use crate::entities::media_server_user_links;
use crate::error::MediaServersError;
use crate::jobs::link_seed::seeded_before;
use crate::service::{MediaServers, parse_iso};
use crate::watch_sync::{
    EngineOptions, JellyfinProvider, RefreshMode, SyncDirection, UserScope, WatchSyncEngine,
    WatchSyncError,
};

/// `use Oban.Worker, queue: :integrations, max_attempts: 3`.
pub const MEDIA_SERVER_WATCHED_SYNC: WorkerDef =
    WorkerDef::new("Mydia.Jobs.MediaServerWatchedSync")
        .queue("integrations")
        .max_attempts(3);

/// A mapping crawl runs at most once per 24 hours
/// (`@mapping_refresh_interval_seconds`).
pub const MAPPING_REFRESH_INTERVAL_SECONDS: i64 = 24 * 60 * 60;

#[derive(Debug)]
enum Mode {
    AllEnabled,
    Server {
        config_id: String,
    },
    Individual {
        config_id: String,
        user_id: Uuid,
        link_id: Option<Uuid>,
    },
}

fn parse_args(args: &Value) -> Mode {
    let string = |key: &str| args.get(key).and_then(Value::as_str);
    if string("mode") == Some("all_enabled") {
        return Mode::AllEnabled;
    }
    if string("mode") == Some("server")
        && let Some(config_id) = string("config_id")
    {
        return Mode::Server {
            config_id: config_id.to_owned(),
        };
    }
    if let (Some(config_id), Some(user_id)) = (string("config_id"), string("user_id"))
        && let Ok(user_id) = Uuid::parse_str(user_id)
    {
        return Mode::Individual {
            config_id: config_id.to_owned(),
            user_id,
            link_id: string("link_id").and_then(|id| Uuid::parse_str(id).ok()),
        };
    }
    // Anything else, an empty map included, runs as the scheduler.
    Mode::AllEnabled
}

/// Worker implementing `Mydia.Jobs.MediaServerWatchedSync`.
pub struct MediaServerWatchedSync {
    servers: MediaServers,
    library: Library,
    playback: Playback,
}

impl MediaServerWatchedSync {
    pub fn new(servers: MediaServers, library: Library, playback: Playback) -> Self {
        Self {
            servers,
            library,
            playback,
        }
    }

    pub fn from_state(state: &AppState) -> Self {
        Self::new(
            MediaServers::from_state(state),
            Library::new(state.db.clone(), state.clock.clone(), state.events.clone()),
            Playback::new(state.db.clone(), state.events.clone(), state.clock.clone()),
        )
    }

    fn engine(&self) -> WatchSyncEngine {
        WatchSyncEngine::new(
            self.servers.clone(),
            self.library.clone(),
            self.playback.clone(),
        )
    }
}

#[mydia_jobs::async_trait]
impl Worker for MediaServerWatchedSync {
    fn def(&self) -> &WorkerDef {
        &MEDIA_SERVER_WATCHED_SYNC
    }

    async fn perform(&self, job: &Job) -> Outcome {
        match parse_args(&job.args) {
            Mode::AllEnabled => self.perform_all_enabled().await,
            Mode::Server { config_id } => self.perform_server(&config_id).await,
            Mode::Individual {
                config_id,
                user_id,
                link_id,
            } => self.perform_individual(&config_id, user_id, link_id).await,
        }
    }
}

impl MediaServerWatchedSync {
    async fn perform_all_enabled(&self) -> Outcome {
        let configs = match self.servers.list_configs().await {
            Ok(configs) => configs,
            Err(err) => return Outcome::Error(err.to_string()),
        };
        for config in configs {
            match skip_reason(&config) {
                Some(reason) => self.record_skip(&config, None, reason).await,
                None => {
                    if let Err(err) = self.enqueue_linked_users(&config).await {
                        return Outcome::Error(err.to_string());
                    }
                }
            }
        }
        Outcome::Ok
    }

    async fn perform_server(&self, config_id: &str) -> Outcome {
        let config = match self.servers.find_config(config_id).await {
            Ok(Some(config)) => config,
            Ok(None) => return Outcome::Ok,
            Err(err) => return Outcome::Error(err.to_string()),
        };
        match skip_reason(&config) {
            Some(reason) => self.record_skip(&config, None, reason).await,
            None => {
                if let Err(err) = self.enqueue_linked_users(&config).await {
                    return Outcome::Error(err.to_string());
                }
            }
        }
        Outcome::Ok
    }

    async fn perform_individual(
        &self,
        config_id: &str,
        user_id: Uuid,
        link_id: Option<Uuid>,
    ) -> Outcome {
        let config = match self.servers.find_config(config_id).await {
            Ok(Some(config)) => config,
            Ok(None) => return Outcome::Ok,
            Err(err) => return Outcome::Error(err.to_string()),
        };
        match self.resolve_user_scope(link_id, user_id).await {
            Ok(scope) => self.run_sync(&config, &scope).await,
            Err(reason) => {
                self.skip(&config, reason, Some(user_id), None).await;
                Outcome::Ok
            }
        }
    }

    async fn resolve_user_scope(
        &self,
        link_id: Option<Uuid>,
        user_id: Uuid,
    ) -> Result<UserScope, &'static str> {
        let Some(link_id) = link_id else {
            return Err("link_not_found");
        };
        let Some(link) = media_server_user_links::Entity::find_by_id(DbUuid(link_id))
            .one(self.servers.db.conn())
            .await
            .map_err(|_| "link_not_found")?
        else {
            return Err("link_not_found");
        };
        if link.user_id.0 != user_id {
            return Err("link_user_mismatch");
        }
        let token = link
            .access_token
            .as_deref()
            .filter(|token| !token.is_empty())
            .map(str::to_owned);
        let remote_user_id = link
            .remote_user_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        if token.is_none() && remote_user_id.is_none() {
            return Err("link_identity_missing");
        }
        Ok(UserScope {
            user_id,
            remote_user_id,
            access_token: token,
        })
    }

    async fn run_sync(&self, config: &ServerConfig, scope: &UserScope) -> Outcome {
        if !config.enabled || !config.watched_sync_enabled() {
            let reason = skip_reason(config).unwrap_or("sync_disabled");
            self.skip(config, reason, Some(scope.user_id), None).await;
            return Outcome::Ok;
        }
        let provider = match provider_for(config) {
            Ok(provider) => provider,
            Err(err) => return Outcome::Error(err),
        };
        let direction =
            SyncDirection::from_setting(config.connection_setting("sync_watched_direction"));
        tracing::info!(
            "Starting watched sync ({}) for {}, user {}",
            direction.as_str(),
            config.name,
            scope.user_id
        );
        let run = self.start_run(config, scope.user_id, direction).await;
        let refresh = refresh_mode(config, &self.servers);
        let previous_mapping_refresh_at = config
            .connection_setting("last_mapping_refresh_at")
            .map(str::to_owned);
        let claimed = self.claim_mapping_refresh(config, refresh).await;
        let options = EngineOptions {
            direction,
            refresh_mappings: refresh,
        };
        match self
            .engine()
            .sync(&provider, &config.server_type, &claimed, scope, &options)
            .await
        {
            Ok(stats) => {
                self.finish_run(run, "ok", stats.to_json(), None).await;
                self.update_last_sync_timestamp(&claimed).await;
                Outcome::Ok
            }
            Err(WatchSyncError::MissingRemoteUserId) => {
                self.skip(&claimed, "missing_remote_user_id", Some(scope.user_id), run)
                    .await;
                Outcome::Ok
            }
            Err(WatchSyncError::MissingUserToken) => {
                self.skip(&claimed, "missing_user_token", Some(scope.user_id), run)
                    .await;
                Outcome::Ok
            }
            Err(err) => {
                let message = describe_error(&err);
                self.finish_run(run, "error", json!({}), Some(&message))
                    .await;
                self.restore_mapping_refresh(
                    &claimed,
                    refresh,
                    previous_mapping_refresh_at.as_deref(),
                )
                .await;
                Outcome::Error(message)
            }
        }
    }

    async fn skip(
        &self,
        config: &ServerConfig,
        reason: &str,
        user_id: Option<Uuid>,
        run: Option<crate::sync_runs::SyncRunView>,
    ) {
        tracing::debug!("Skipping watched sync for {}: {reason}", config.name);
        if let Some(run) = run {
            if let Err(err) = self.servers.skip_run(run.id, reason).await {
                tracing::warn!("Could not record sync run skip: {err}");
            }
        } else {
            self.record_skip(config, user_id, reason).await;
        }
    }

    async fn start_run(
        &self,
        config: &ServerConfig,
        user_id: Uuid,
        direction: SyncDirection,
    ) -> Option<crate::sync_runs::SyncRunView> {
        match self
            .servers
            .start_run(
                &config.server_type,
                &config.id,
                Some(user_id),
                Some(direction.as_str()),
            )
            .await
        {
            Ok(run) => Some(run),
            Err(err) => {
                tracing::warn!("Could not record sync run start: {err}");
                None
            }
        }
    }

    async fn finish_run(
        &self,
        run: Option<crate::sync_runs::SyncRunView>,
        status: &str,
        counts: Value,
        error: Option<&str>,
    ) {
        let Some(run) = run else {
            return;
        };
        if let Err(err) = self
            .servers
            .finish_run(run.id, status, &counts, error)
            .await
        {
            tracing::warn!("Could not record sync run finish: {err}");
        }
    }

    async fn record_skip(&self, config: &ServerConfig, user_id: Option<Uuid>, reason: &str) {
        if let Err(err) = self
            .servers
            .record_skip(&config.server_type, &config.id, user_id, reason)
            .await
        {
            tracing::warn!("Could not record sync skip: {err}");
        }
    }

    async fn enqueue_linked_users(&self, config: &ServerConfig) -> Result<(), MediaServersError> {
        let links = self.servers.list_links(&config.id).await?;
        if links.is_empty() {
            self.handle_no_links(config).await
        } else {
            for link in links {
                self.servers
                    .enqueue_watched_sync_user(&config.id, link.user_id, link.id)
                    .await?;
            }
            Ok(())
        }
    }

    async fn handle_no_links(&self, config: &ServerConfig) -> Result<(), MediaServersError> {
        if config.read_only || seeded_before(config) {
            self.record_skip(config, None, "no_user_mapping").await;
        } else {
            self.servers.enqueue_link_seed(&config.id).await?;
            self.record_skip(config, None, "seeding_links").await;
        }
        Ok(())
    }

    async fn claim_mapping_refresh(
        &self,
        config: &ServerConfig,
        refresh: RefreshMode,
    ) -> ServerConfig {
        if refresh != RefreshMode::Force {
            return config.clone();
        }
        let iso = self.servers.iso_now();
        match self
            .servers
            .update_connection_settings(config, |settings| {
                settings.insert("last_mapping_refresh_at".to_owned(), Value::String(iso));
            })
            .await
        {
            Ok(updated) => updated,
            Err(err) => {
                tracing::warn!("Could not claim mapping refresh for {}: {err}", config.name);
                config.clone()
            }
        }
    }

    async fn restore_mapping_refresh(
        &self,
        config: &ServerConfig,
        refresh: RefreshMode,
        previous: Option<&str>,
    ) {
        if refresh != RefreshMode::Force {
            return;
        }
        let previous = previous.map(str::to_owned);
        if let Err(err) = self
            .servers
            .update_connection_settings(config, move |settings| match &previous {
                Some(value) => {
                    settings.insert(
                        "last_mapping_refresh_at".to_owned(),
                        Value::String(value.clone()),
                    );
                }
                None => {
                    settings.remove("last_mapping_refresh_at");
                }
            })
            .await
        {
            tracing::warn!(
                "Could not restore mapping refresh for {}: {err}",
                config.name
            );
        }
    }

    async fn update_last_sync_timestamp(&self, config: &ServerConfig) {
        let iso = self.servers.iso_now();
        if let Err(err) = self
            .servers
            .update_connection_settings(config, |settings| {
                settings.insert("last_watched_sync_at".to_owned(), Value::String(iso));
            })
            .await
        {
            tracing::warn!(
                "Could not stamp last watched sync for {}: {err}",
                config.name
            );
        }
    }
}

fn skip_reason(config: &ServerConfig) -> Option<&'static str> {
    if !config.enabled {
        return Some("server_disabled");
    }
    if !config.watched_sync_enabled() {
        return Some("sync_disabled");
    }
    if config.server_type != "jellyfin" {
        return Some("unsupported_provider");
    }
    if config.token.as_deref().is_none_or(str::is_empty) {
        return Some("no_token");
    }
    None
}

fn provider_for(config: &ServerConfig) -> Result<JellyfinProvider, String> {
    match config.server_type.as_str() {
        "jellyfin" => Ok(JellyfinProvider::direct()),
        other => Err(format!("Unsupported media server type: {other}")),
    }
}

fn refresh_mode(config: &ServerConfig, servers: &MediaServers) -> RefreshMode {
    let Some(value) = config.connection_setting("last_mapping_refresh_at") else {
        return RefreshMode::Force;
    };
    let Some(at) = parse_iso(value) else {
        return RefreshMode::Force;
    };
    let age = (servers.now_seconds() - at).num_seconds();
    if (0..MAPPING_REFRESH_INTERVAL_SECONDS).contains(&age) {
        RefreshMode::Auto
    } else {
        RefreshMode::Force
    }
}

fn describe_error(err: &WatchSyncError) -> String {
    match err {
        WatchSyncError::Client(client) => client.to_string(),
        er => format!("{er:?}"),
    }
}

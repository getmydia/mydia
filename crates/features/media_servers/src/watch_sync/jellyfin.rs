//! Jellyfin implementation of the watch-sync provider
//! (`Mydia.WatchSync.Providers.Jellyfin`).

use chrono::{DateTime, SubsecRound as _, Utc};

use crate::client::{Jellyfin, JellyfinItem, position_seconds};
use crate::config::ServerConfig;
use crate::error::ClientError;
use crate::watch_sync::provider::{
    ExternalIds, MappingKind, Provider, RemoteMapping, RemoteState, UserScope, WatchSyncError,
};
use crate::watch_sync::reconciler::Change;

const PAGE_SIZE: usize = 200;

/// Jellyfin's provider. Cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct JellyfinProvider {
    client: Jellyfin,
}

impl JellyfinProvider {
    pub fn new(client: Jellyfin) -> Self {
        Self { client }
    }

    pub fn direct() -> Self {
        Self {
            client: Jellyfin::direct(),
        }
    }
}

#[mydia_jobs::async_trait]
impl Provider for JellyfinProvider {
    async fn refresh_mappings(
        &self,
        instance: &ServerConfig,
    ) -> Result<Vec<RemoteMapping>, WatchSyncError> {
        let items = self
            .client
            .list_items(instance, None, PAGE_SIZE)
            .await
            .map_err(client_error)?;
        Ok(items.iter().map(to_mapping).collect())
    }

    async fn list_changes(
        &self,
        instance: &ServerConfig,
        scope: &UserScope,
        since: Option<DateTime<Utc>>,
    ) -> Result<Vec<RemoteState>, WatchSyncError> {
        let user_id = remote_user_id(scope)?;
        let items = self
            .client
            .list_items(instance, Some(user_id), PAGE_SIZE)
            .await
            .map_err(client_error)?;
        Ok(items
            .iter()
            .map(to_remote_state)
            .filter(|state| changed_since(state, since.as_ref()))
            .collect())
    }

    async fn apply_change(
        &self,
        instance: &ServerConfig,
        scope: &UserScope,
        remote_id: &str,
        change: &Change,
    ) -> Result<(), WatchSyncError> {
        let user_id = remote_user_id(scope)?;
        let watched = if change.watched {
            self.client.mark_played(instance, user_id, remote_id).await
        } else {
            self.client
                .mark_unplayed(instance, user_id, remote_id)
                .await
        };
        watched.map_err(client_error)?;
        if let Some(seconds) = change.position_seconds
            && seconds > 0
        {
            self.client
                .set_position(instance, user_id, remote_id, seconds)
                .await
                .map_err(client_error)?;
        }
        Ok(())
    }
}

fn client_error(err: ClientError) -> WatchSyncError {
    WatchSyncError::Client(err)
}

fn remote_user_id(scope: &UserScope) -> Result<&str, WatchSyncError> {
    scope
        .remote_user_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .ok_or(WatchSyncError::MissingRemoteUserId)
}

fn to_mapping(item: &JellyfinItem) -> RemoteMapping {
    RemoteMapping {
        remote_id: item.id.clone(),
        external_ids: external_ids(item),
        season_number: item.parent_index_number,
        episode_number: item.index_number,
        kind: if item.item_type.as_deref() == Some("Episode") {
            MappingKind::Episode
        } else {
            MappingKind::Movie
        },
    }
}

fn external_ids(item: &JellyfinItem) -> ExternalIds {
    let mut ids = ExternalIds::default();
    for (key, value) in &item.provider_ids {
        match key.to_lowercase().as_str() {
            "tmdb" => ids.tmdb = Some(value.clone()),
            "tvdb" => ids.tvdb = Some(value.clone()),
            "imdb" => ids.imdb = Some(value.clone()),
            _ => {}
        }
    }
    ids
}

fn to_remote_state(item: &JellyfinItem) -> RemoteState {
    RemoteState {
        remote_id: item.id.clone(),
        watched: item.user_data.played,
        position_seconds: position_seconds(item.user_data.playback_position_ticks),
        at: parse_date(item.user_data.last_played_date.as_deref()),
    }
}

fn parse_date(value: Option<&str>) -> Option<DateTime<Utc>> {
    let value = value?;
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.with_timezone(&Utc).trunc_subsecs(6))
}

fn changed_since(state: &RemoteState, since: Option<&DateTime<Utc>>) -> bool {
    let Some(since) = since else {
        return true;
    };
    // Jellyfin's UpdatePlayState never stamps LastPlayedDate and MarkUnplayed
    // nulls it, so a nil date does not mean "unchanged": items carrying real
    // state are included regardless of date.
    match state.at {
        None => state.watched || state.position_seconds.unwrap_or(0) > 0,
        Some(at) => at >= *since,
    }
}

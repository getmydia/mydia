//! Provider-generic watch-sync engine (`Mydia.WatchSync.Engine`): mapping
//! crawl, incremental cursor, reconciliation and snapshot persistence.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_http::AppState;
use mydia_library::api_items::ExternalId;
use mydia_library::hooks::ItemKey;
use mydia_library::{FileRef, Library};
use mydia_streaming::playback::{Attr, Playback};
use sea_orm::sea_query::OnConflict;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, Condition, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, QueryOrder as _, QuerySelect as _, Set,
};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entities::{remote_item_mappings, watch_sync_states};
use crate::service::MediaServers;
use crate::watch_sync::provider::{
    ExternalIds, MappingKind, Provider, RemoteMapping, RemoteState, UserScope, WatchSyncError,
};
use crate::watch_sync::reconciler::{self, Change, Decision, Side};

const CURSOR_OVERLAP_SECONDS: i64 = 900;

/// Which direction the operator chose (`sync_watched_direction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncDirection {
    Import,
    Export,
    #[default]
    Bidirectional,
}

impl SyncDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            SyncDirection::Import => "import",
            SyncDirection::Export => "export",
            SyncDirection::Bidirectional => "bidirectional",
        }
    }

    /// `get_sync_direction/1`: anything but `import`/`export` is bidirectional.
    pub fn from_setting(value: Option<&str>) -> Self {
        match value {
            Some("import") => SyncDirection::Import,
            Some("export") => SyncDirection::Export,
            _ => SyncDirection::Bidirectional,
        }
    }
}

/// How the mapping crawl is treated (`:auto`, `:skip` or `:force`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RefreshMode {
    #[default]
    Auto,
    Skip,
    Force,
}

/// The counters a sync reports (`@empty_counts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct SyncCounts {
    pub imported: u64,
    pub exported: u64,
    pub not_found: u64,
    pub unchanged: u64,
    pub skipped_by_direction: u64,
}

impl SyncCounts {
    /// The counts as the `sync_runs.counts` JSON map.
    pub fn to_json(self) -> Value {
        json!({
            "imported": self.imported,
            "exported": self.exported,
            "not_found": self.not_found,
            "unchanged": self.unchanged,
            "skipped_by_direction": self.skipped_by_direction,
        })
    }
}

/// One sync's options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineOptions {
    pub direction: SyncDirection,
    pub refresh_mappings: RefreshMode,
}

impl Default for EngineOptions {
    fn default() -> Self {
        Self {
            direction: SyncDirection::Bidirectional,
            refresh_mappings: RefreshMode::Auto,
        }
    }
}

/// The local movie or episode a mapping names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ContentKey {
    Movie(Uuid),
    Episode(Uuid),
}

impl ContentKey {
    fn item_key(self) -> ItemKey {
        match self {
            ContentKey::Movie(id) => ItemKey::Movie(id),
            ContentKey::Episode(id) => ItemKey::Episode(id),
        }
    }
}

/// The watch-sync engine over the slice's tables, library and playback.
#[derive(Clone)]
pub struct WatchSyncEngine {
    servers: MediaServers,
    library: Library,
    playback: Playback,
}

impl std::fmt::Debug for WatchSyncEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WatchSyncEngine").finish_non_exhaustive()
    }
}

impl WatchSyncEngine {
    pub fn new(servers: MediaServers, library: Library, playback: Playback) -> Self {
        Self {
            servers,
            library,
            playback,
        }
    }

    /// The engine over the server's shared state.
    pub fn from_state(state: &AppState) -> Self {
        Self::new(
            MediaServers::from_state(state),
            Library::new(state.db.clone(), state.clock.clone(), state.events.clone()),
            Playback::new(state.db.clone(), state.events.clone(), state.clock.clone()),
        )
    }

    pub(crate) fn db(&self) -> &Db {
        &self.servers.db
    }

    fn now_seconds(&self) -> DateTime<Utc> {
        self.servers.now_seconds()
    }

    /// `Engine.sync/4`: drives one provider through one sync for one user.
    pub async fn sync(
        &self,
        provider: &dyn Provider,
        provider_name: &str,
        instance: &crate::config::ServerConfig,
        scope: &UserScope,
        options: &EngineOptions,
    ) -> Result<SyncCounts, WatchSyncError> {
        let instance_id = instance.id.clone();
        let origin = format!("sync:{provider_name}");
        self.maybe_refresh(provider, provider_name, instance, options.refresh_mappings)
            .await?;
        let since = self
            .listing_since(scope.user_id, provider_name, &instance_id)
            .await?;
        let changes = provider.list_changes(instance, scope, since).await?;
        let (by_remote, by_content) = self.mapping_index(provider_name, &instance_id).await?;
        let mut mapped = Vec::new();
        let mut not_found = 0u64;
        for change in changes {
            if by_remote.contains_key(&change.remote_id) {
                mapped.push(change);
            } else {
                not_found += 1;
            }
        }
        let mut counts = SyncCounts {
            not_found,
            ..SyncCounts::default()
        };
        let mut groups: HashMap<ContentKey, Vec<RemoteState>> = HashMap::new();
        for change in mapped {
            if let Some(content) = by_remote.get(&change.remote_id) {
                groups.entry(*content).or_default().push(change);
            }
        }
        let context = Context {
            provider: provider_name,
            instance_id: &instance_id,
            origin: &origin,
            direction: options.direction,
        };
        for (content, copies) in groups {
            let remote_ids = by_content.get(&content).cloned().unwrap_or_default();
            self.reconcile_one(
                provider,
                instance,
                scope,
                &context,
                content,
                &remote_ids,
                copies,
                &mut counts,
            )
            .await?;
        }
        Ok(counts)
    }

    // ── Mapping refresh ────────────────────────────────────────────────

    async fn maybe_refresh(
        &self,
        provider: &dyn Provider,
        provider_name: &str,
        instance: &crate::config::ServerConfig,
        mode: RefreshMode,
    ) -> Result<(), WatchSyncError> {
        let instance_id = instance.id.clone();
        let refresh = match mode {
            RefreshMode::Skip => false,
            RefreshMode::Force => true,
            RefreshMode::Auto => !self.mapped_any(provider_name, &instance_id).await?,
        };
        if !refresh {
            return Ok(());
        }
        let crawl_started = self.now_seconds();
        let mappings = provider.refresh_mappings(instance).await?;
        for mapping in &mappings {
            let Some(content) = self.resolve_local(mapping).await? else {
                continue;
            };
            let seen_at = self.now_seconds();
            if let Err(err) = self
                .upsert_mapping(
                    provider_name,
                    &instance_id,
                    content,
                    &mapping.remote_id,
                    seen_at,
                )
                .await
            {
                tracing::warn!("mapping upsert failed: {err}");
            }
        }
        if !mappings.is_empty() {
            self.prune_unseen(provider_name, &instance_id, crawl_started)
                .await?;
        }
        Ok(())
    }

    async fn resolve_local(
        &self,
        mapping: &RemoteMapping,
    ) -> Result<Option<ContentKey>, WatchSyncError> {
        match mapping.kind {
            MappingKind::Movie => Ok(self
                .find_local_item(&mapping.external_ids, "movie")
                .await?
                .map(ContentKey::Movie)),
            MappingKind::Episode => {
                let (Some(season), Some(episode)) = (mapping.season_number, mapping.episode_number)
                else {
                    return Ok(None);
                };
                let Some(show_id) = self
                    .find_local_item(&mapping.external_ids, "tv_show")
                    .await?
                else {
                    return Ok(None);
                };
                let items = self.library.api_items(&[show_id]).await?;
                let episode_id = items
                    .into_iter()
                    .filter(|item| item.id == show_id)
                    .flat_map(|item| item.episodes)
                    .find(|ep| ep.season_number == season && ep.episode_number == episode)
                    .map(|ep| ep.id);
                Ok(episode_id.map(ContentKey::Episode))
            }
        }
    }

    /// `Media.find_by_external_ids/3` order: imdb, tvdb, tmdb.
    async fn find_local_item(
        &self,
        ids: &ExternalIds,
        kind: &str,
    ) -> Result<Option<Uuid>, WatchSyncError> {
        if let Some(imdb) = ids.imdb.as_deref().filter(|s| !s.is_empty())
            && let Some(id) = self
                .library
                .find_by_external_id(&ExternalId::Imdb(imdb.to_owned()), Some(kind))
                .await?
        {
            return Ok(Some(id));
        }
        if let Some(tvdb) = ids.tvdb.as_deref().and_then(parse_external_id)
            && let Some(id) = self
                .library
                .find_by_external_id(&ExternalId::Tvdb(tvdb), Some(kind))
                .await?
        {
            return Ok(Some(id));
        }
        if let Some(tmdb) = ids.tmdb.as_deref().and_then(parse_external_id)
            && let Some(id) = self
                .library
                .find_by_external_id(&ExternalId::Tmdb(tmdb), Some(kind))
                .await?
        {
            return Ok(Some(id));
        }
        Ok(None)
    }

    async fn upsert_mapping(
        &self,
        provider: &str,
        instance_id: &str,
        content: ContentKey,
        remote_id: &str,
        seen_at: DateTime<Utc>,
    ) -> Result<(), sea_orm::DbErr> {
        let now = UtcSeconds::new(seen_at);
        let (media_item_id, episode_id, conflict) = match content {
            ContentKey::Movie(id) => (
                Some(DbUuid(id)),
                None,
                OnConflict::columns([
                    remote_item_mappings::Column::Provider,
                    remote_item_mappings::Column::ProviderInstanceId,
                    remote_item_mappings::Column::MediaItemId,
                    remote_item_mappings::Column::RemoteId,
                ])
                .update_columns([
                    remote_item_mappings::Column::LastSeenAt,
                    remote_item_mappings::Column::UpdatedAt,
                ])
                .to_owned(),
            ),
            ContentKey::Episode(id) => (
                None,
                Some(DbUuid(id)),
                OnConflict::columns([
                    remote_item_mappings::Column::Provider,
                    remote_item_mappings::Column::ProviderInstanceId,
                    remote_item_mappings::Column::EpisodeId,
                    remote_item_mappings::Column::RemoteId,
                ])
                .update_columns([
                    remote_item_mappings::Column::LastSeenAt,
                    remote_item_mappings::Column::UpdatedAt,
                ])
                .to_owned(),
            ),
        };
        let active = remote_item_mappings::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            provider: Set(provider.to_owned()),
            provider_instance_id: Set(instance_id.to_owned()),
            media_item_id: Set(media_item_id),
            episode_id: Set(episode_id),
            remote_id: Set(remote_id.to_owned()),
            last_seen_at: Set(Some(now)),
            inserted_at: Set(now),
            updated_at: Set(now),
        };
        remote_item_mappings::Entity::insert(active)
            .on_conflict(conflict)
            .exec_without_returning(self.db().conn())
            .await?;
        Ok(())
    }

    async fn prune_unseen(
        &self,
        provider: &str,
        instance_id: &str,
        crawl_started: DateTime<Utc>,
    ) -> Result<(), WatchSyncError> {
        let cutoff = UtcSeconds::new(crawl_started);
        remote_item_mappings::Entity::delete_many()
            .filter(remote_item_mappings::Column::Provider.eq(provider))
            .filter(remote_item_mappings::Column::ProviderInstanceId.eq(instance_id))
            .filter(
                Condition::any()
                    .add(remote_item_mappings::Column::LastSeenAt.is_null())
                    .add(remote_item_mappings::Column::LastSeenAt.lt(cutoff)),
            )
            .exec(self.db().conn())
            .await?;
        Ok(())
    }

    async fn mapped_any(&self, provider: &str, instance_id: &str) -> Result<bool, WatchSyncError> {
        Ok(remote_item_mappings::Entity::find()
            .filter(remote_item_mappings::Column::Provider.eq(provider))
            .filter(remote_item_mappings::Column::ProviderInstanceId.eq(instance_id))
            .one(self.db().conn())
            .await?
            .is_some())
    }

    async fn mappings_added_since(
        &self,
        provider: &str,
        instance_id: &str,
        marker: DateTime<Utc>,
    ) -> Result<bool, WatchSyncError> {
        Ok(remote_item_mappings::Entity::find()
            .filter(remote_item_mappings::Column::Provider.eq(provider))
            .filter(remote_item_mappings::Column::ProviderInstanceId.eq(instance_id))
            .filter(remote_item_mappings::Column::InsertedAt.gte(UtcSeconds::new(marker)))
            .one(self.db().conn())
            .await?
            .is_some())
    }

    async fn mapping_index(
        &self,
        provider: &str,
        instance_id: &str,
    ) -> Result<
        (
            HashMap<String, ContentKey>,
            HashMap<ContentKey, Vec<String>>,
        ),
        WatchSyncError,
    > {
        let rows = remote_item_mappings::Entity::find()
            .filter(remote_item_mappings::Column::Provider.eq(provider))
            .filter(remote_item_mappings::Column::ProviderInstanceId.eq(instance_id))
            .order_by_asc(remote_item_mappings::Column::InsertedAt)
            .order_by_asc(remote_item_mappings::Column::Id)
            .all(self.db().conn())
            .await?;
        let mut by_remote = HashMap::new();
        let mut by_content: HashMap<ContentKey, Vec<String>> = HashMap::new();
        for row in rows {
            let content = if let Some(episode_id) = row.episode_id {
                ContentKey::Episode(episode_id.0)
            } else if let Some(media_item_id) = row.media_item_id {
                ContentKey::Movie(media_item_id.0)
            } else {
                continue;
            };
            by_remote.insert(row.remote_id.clone(), content);
            by_content.entry(content).or_default().push(row.remote_id);
        }
        Ok((by_remote, by_content))
    }

    // ── Cursor ─────────────────────────────────────────────────────────

    async fn listing_since(
        &self,
        user_id: Uuid,
        provider: &str,
        instance_id: &str,
    ) -> Result<Option<DateTime<Utc>>, WatchSyncError> {
        let marker = self
            .servers
            .last_successful_run_started_at(provider, instance_id, user_id)
            .await?;
        let Some(marker) = marker else {
            return Ok(None);
        };
        if self
            .mappings_added_since(provider, instance_id, marker)
            .await?
        {
            return Ok(None);
        }
        let synced: Vec<Option<UtcSeconds>> = watch_sync_states::Entity::find()
            .select_only()
            .column(watch_sync_states::Column::SyncedAt)
            .filter(watch_sync_states::Column::UserId.eq(DbUuid(user_id)))
            .filter(watch_sync_states::Column::Provider.eq(provider))
            .filter(watch_sync_states::Column::ProviderInstanceId.eq(instance_id))
            .into_tuple()
            .all(self.db().conn())
            .await?;
        let Some(latest) = synced.into_iter().flatten().map(UtcSeconds::get).max() else {
            return Ok(None);
        };
        Ok(Some(latest - Duration::seconds(CURSOR_OVERLAP_SECONDS)))
    }

    // ── Reconciliation ─────────────────────────────────────────────────

    #[allow(clippy::too_many_arguments, reason = "mirrors Engine.reconcile_one/8")]
    async fn reconcile_one(
        &self,
        provider: &dyn Provider,
        instance: &crate::config::ServerConfig,
        scope: &UserScope,
        context: &Context<'_>,
        item: ContentKey,
        remote_ids: &[String],
        copies: Vec<RemoteState>,
        counts: &mut SyncCounts,
    ) -> Result<(), WatchSyncError> {
        let user_id = scope.user_id;
        let local = self.local_side(user_id, item).await?;
        let state_row = self
            .get_state(user_id, context.provider, context.instance_id, item)
            .await?;
        let remote = remote_side(&copies, remote_ids, state_row.as_ref());
        let snapshot = state_row.as_ref().map(snapshot_side);
        let remote_at = remote.at;
        match reconciler::resolve(&local, &remote, snapshot.as_ref()) {
            Decision::Noop => counts.unchanged += 1,
            Decision::Pull(resolved) if context.direction == SyncDirection::Export => {
                self.put_state(state_row, user_id, context, item, resolved, remote_at)
                    .await?;
                counts.skipped_by_direction += 1;
            }
            Decision::Push(resolved) if context.direction == SyncDirection::Import => {
                self.put_state(state_row, user_id, context, item, resolved, remote_at)
                    .await?;
                counts.skipped_by_direction += 1;
            }
            Decision::Pull(resolved) => {
                self.apply_local(user_id, item, &resolved, remote_at, context.origin)
                    .await?;
                self.put_state(state_row, user_id, context, item, resolved, remote_at)
                    .await?;
                counts.imported += 1;
            }
            Decision::Push(resolved) => {
                let failures = self
                    .push_to_copies(provider, instance, scope, remote_ids, &resolved)
                    .await;
                if failures.is_empty() {
                    self.put_state(state_row, user_id, context, item, resolved, remote_at)
                        .await?;
                    counts.exported += 1;
                } else {
                    tracing::warn!(
                        content = ?item,
                        failures = ?failures,
                        "watch sync push failed"
                    );
                }
            }
            Decision::RecordOnly(resolved) => {
                self.put_state(state_row, user_id, context, item, resolved, remote_at)
                    .await?;
                counts.unchanged += 1;
            }
        }
        Ok(())
    }

    async fn push_to_copies(
        &self,
        provider: &dyn Provider,
        instance: &crate::config::ServerConfig,
        scope: &UserScope,
        remote_ids: &[String],
        resolved: &Change,
    ) -> Vec<(String, String)> {
        let mut failures = Vec::new();
        for remote_id in remote_ids {
            if let Err(err) = provider
                .apply_change(instance, scope, remote_id, resolved)
                .await
            {
                failures.push((remote_id.clone(), err.to_string()));
            }
        }
        failures
    }

    // ── Local playback ─────────────────────────────────────────────────

    async fn local_side(&self, user_id: Uuid, content: ContentKey) -> Result<Side, WatchSyncError> {
        let key = content.item_key();
        Ok(match self.playback.get(user_id, key).await? {
            None => Side {
                watched: false,
                position_seconds: None,
                at: None,
            },
            Some(row) => Side {
                watched: row.watched == Some(true),
                position_seconds: Some(row.position_seconds),
                at: row.last_watched_at.map(UtcSeconds::get),
            },
        })
    }

    async fn locally_watched(
        &self,
        user_id: Uuid,
        content: ContentKey,
    ) -> Result<bool, WatchSyncError> {
        Ok(self
            .playback
            .get(user_id, content.item_key())
            .await?
            .is_some_and(|row| row.watched == Some(true)))
    }

    /// `Engine.apply_local/5`.
    ///
    /// `SIMPLIFIED(media_servers)`: the public `Playback` API does not expose
    /// the authoritative-watched write or a chosen `last_watched_at`, so a
    /// pull with a position writes through `Playback::update` (and
    /// `mark_watched` when needed); the 90% auto-mark can win over a remote
    /// unwatched flag, and `last_watched_at` is stamped now. A full port adds
    /// an authoritative `save_progress` to `streaming`.
    async fn apply_local(
        &self,
        user_id: Uuid,
        content: ContentKey,
        resolved: &Change,
        at: Option<DateTime<Utc>>,
        origin: &str,
    ) -> Result<(), WatchSyncError> {
        let _watched_at = at.unwrap_or_else(|| self.now_seconds());
        let key = content.item_key();
        if !resolved.watched && self.locally_watched(user_id, content).await? {
            return self.delete_progress(user_id, key, origin).await;
        }
        if let Some(position) = resolved.position_seconds {
            let duration = self.duration_for(content, position).await;
            let row = self
                .playback
                .update(
                    user_id,
                    key,
                    Attr::Int(i64::from(position)),
                    Attr::Int(i64::from(duration)),
                    origin,
                )
                .await?;
            if resolved.watched && row.watched != Some(true) {
                self.playback.mark_watched(user_id, key, origin).await?;
            }
            Ok(())
        } else if resolved.watched {
            self.playback.mark_watched(user_id, key, origin).await?;
            Ok(())
        } else {
            self.delete_progress(user_id, key, origin).await
        }
    }

    async fn delete_progress(
        &self,
        user_id: Uuid,
        key: ItemKey,
        origin: &str,
    ) -> Result<(), WatchSyncError> {
        match self.playback.mark_unwatched(user_id, key, origin).await {
            Ok(()) | Err(mydia_streaming::playback::PlaybackError::NotFound) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    /// `SIMPLIFIED(media_servers)`: Elixir reads any user's playback-progress
    /// duration (`Playback.get_progress_duration/1`); the public `Playback`
    /// API has no cross-user read, so this uses the local file's metadata
    /// duration and falls back to the imported position.
    async fn duration_for(&self, content: ContentKey, position_seconds: i32) -> i32 {
        let principal = Principal::new(
            Uuid::nil(),
            Role::Admin,
            Restrictions::default(),
            None,
            AuthMethod::Session,
        );
        let file_ref = match content {
            ContentKey::Movie(id) => FileRef::Movie(id),
            ContentKey::Episode(id) => FileRef::Episode(id),
        };
        let duration = self
            .library
            .playable_file(&principal, file_ref)
            .await
            .ok()
            .and_then(|file| file.duration)
            .filter(|d| *d > 0.0)
            .and_then(|d| {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "media durations in seconds fit an i32"
                )]
                let rounded = d.round() as i32;
                (rounded > 0).then_some(rounded)
            });
        duration.unwrap_or_else(|| position_seconds.max(1))
    }

    // ── Snapshot persistence ───────────────────────────────────────────

    async fn get_state(
        &self,
        user_id: Uuid,
        provider: &str,
        instance_id: &str,
        content: ContentKey,
    ) -> Result<Option<watch_sync_states::Model>, WatchSyncError> {
        let mut query = watch_sync_states::Entity::find()
            .filter(watch_sync_states::Column::UserId.eq(DbUuid(user_id)))
            .filter(watch_sync_states::Column::Provider.eq(provider))
            .filter(watch_sync_states::Column::ProviderInstanceId.eq(instance_id));
        query = match content {
            ContentKey::Movie(id) => {
                query.filter(watch_sync_states::Column::MediaItemId.eq(DbUuid(id)))
            }
            ContentKey::Episode(id) => {
                query.filter(watch_sync_states::Column::EpisodeId.eq(DbUuid(id)))
            }
        };
        Ok(query.one(self.db().conn()).await?)
    }

    async fn put_state(
        &self,
        existing: Option<watch_sync_states::Model>,
        user_id: Uuid,
        context: &Context<'_>,
        item: ContentKey,
        resolved: Change,
        remote_at: Option<DateTime<Utc>>,
    ) -> Result<(), WatchSyncError> {
        let now = UtcSeconds::new(self.now_seconds());
        let remote_at = remote_at.map(UtcSeconds::new);
        if let Some(model) = existing {
            let mut active = model.into_active_model();
            active.synced_watched = Set(resolved.watched);
            active.synced_position_seconds = Set(resolved.position_seconds);
            active.synced_at = Set(Some(now));
            active.remote_last_watched_at = Set(remote_at);
            active.updated_at = Set(now);
            active.update(self.db().conn()).await?;
        } else {
            let (media_item_id, episode_id) = match item {
                ContentKey::Movie(id) => (Some(DbUuid(id)), None),
                ContentKey::Episode(id) => (None, Some(DbUuid(id))),
            };
            watch_sync_states::ActiveModel {
                id: Set(DbUuid(Uuid::new_v4())),
                user_id: Set(DbUuid(user_id)),
                provider: Set(context.provider.to_owned()),
                provider_instance_id: Set(context.instance_id.to_owned()),
                media_item_id: Set(media_item_id),
                episode_id: Set(episode_id),
                synced_watched: Set(resolved.watched),
                synced_position_seconds: Set(resolved.position_seconds),
                synced_at: Set(Some(now)),
                remote_last_watched_at: Set(remote_at),
                inserted_at: Set(now),
                updated_at: Set(now),
            }
            .insert(self.db().conn())
            .await?;
        }
        Ok(())
    }
}

struct Context<'a> {
    provider: &'a str,
    instance_id: &'a str,
    origin: &'a str,
    direction: SyncDirection,
}

fn snapshot_side(state: &watch_sync_states::Model) -> Side {
    Side {
        watched: state.synced_watched,
        position_seconds: state.synced_position_seconds,
        at: state.remote_last_watched_at.map(UtcSeconds::get),
    }
}

fn blank_copy(copy: &RemoteState) -> bool {
    !copy.watched && copy.position_seconds.unwrap_or(0) == 0 && copy.at.is_none()
}

fn remote_side(
    copies: &[RemoteState],
    remote_ids: &[String],
    state: Option<&watch_sync_states::Model>,
) -> Side {
    let listed: usize = copies
        .iter()
        .map(|c| c.remote_id.as_str())
        .collect::<HashSet<_>>()
        .len();
    let informative: Vec<&RemoteState> = if state.is_some_and(|s| s.synced_watched) {
        copies.iter().filter(|c| !blank_copy(c)).collect()
    } else {
        copies.iter().collect()
    };
    if informative.is_empty() {
        return state.map_or(
            Side {
                watched: false,
                position_seconds: None,
                at: None,
            },
            snapshot_side,
        );
    }
    let sides: Vec<Side> = informative
        .iter()
        .map(|c| Side {
            watched: c.watched,
            position_seconds: c.position_seconds,
            at: c.at,
        })
        .collect();
    let mut merged = reconciler::merge_remotes(&sides);
    if let Some(state) = state
        && listed < remote_ids.len()
        && state.synced_watched
    {
        merged.watched = true;
    }
    merged
}

fn parse_external_id(value: &str) -> Option<i32> {
    value.parse::<i32>().ok()
}

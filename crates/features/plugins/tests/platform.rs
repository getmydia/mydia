//! Service-level tests for the plugins slice: lifecycle, KV store, logs,
//! page grants/pending writes/journal undo and shelves, with an in-process
//! guest-runtime double and hook double (no network).
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::items_after_statements,
    clippy::uninlined_format_args,
    clippy::significant_drop_tightening,
    clippy::assigning_clones,
    clippy::needless_pass_by_value,
    clippy::similar_names,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    unused_qualifications,
    reason = "test: a setup failure or unexpected result must fail the test"
)]

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use mydia_accounts::{Accounts, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::{Clock as _, FixedClock};
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::DbUuid;
use mydia_events::{Audience, Event, EventBus};
use mydia_plugins::Activation;
use mydia_plugins::configs;
use mydia_plugins::entities::plugin_logs;
use mydia_plugins::error::{PluginError, PluginErrorType};
use mydia_plugins::grants;
use mydia_plugins::hooks::{
    CollectionInput, CollectionRow, CollectionSnapshot, ContentRef, ExternalIds, FavoriteResult,
    LibraryItemProjection, MediaAddResult, MediaItemProjection, MetadataSummary, PageCursor,
    PlatformHooks, PlaybackProgressRow, PreparedAdd, ProgressSnapshot, ProgressWrite, RequestInput,
    RequestRow, SearchHit, WatchWriteStatus,
};
use mydia_plugins::instances;
use mydia_plugins::kv;
use mydia_plugins::logs::{self, NewLog};
use mydia_plugins::page::{UndoError, WriteOutcome};
use mydia_plugins::runtime::{ContractVersion, GuestCall, GuestCallResult, GuestRuntime, Handler};
use mydia_plugins::service::GuestCallOptions;
use mydia_plugins::shelves::{self, ShelfFillOutcome};
use mydia_plugins::{host_functions::HostContext, service::PluginsService};
use sea_orm::{ActiveModelTrait as _, Set};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";

#[derive(Default)]
struct FakeRuntimeState {
    running: HashSet<String>,
    calls: Vec<GuestCall>,
    responses: VecDeque<GuestCallResult>,
    /// While set, page calls and shelf fills stay in the guest until it has a
    /// permit for them.
    hold_pages: Option<Arc<tokio::sync::Semaphore>>,
}

#[derive(Default)]
struct FakeRuntime {
    state: Mutex<FakeRuntimeState>,
}

impl FakeRuntime {
    fn push(&self, response: GuestCallResult) {
        self.state.lock().unwrap().responses.push_back(response);
    }
}

#[async_trait]
impl GuestRuntime for FakeRuntime {
    async fn validate_component(&self, _wasm: &[u8]) -> Result<ContractVersion, PluginError> {
        Ok(ContractVersion::V18)
    }

    async fn start_plugin(&self, slug: &str, _wasm: &[u8]) -> Result<ContractVersion, PluginError> {
        self.state.lock().unwrap().running.insert(slug.to_owned());
        Ok(ContractVersion::V18)
    }

    async fn stop_plugin(&self, slug: &str) {
        self.state.lock().unwrap().running.remove(slug);
    }

    fn running(&self, slug: &str) -> bool {
        self.state.lock().unwrap().running.contains(slug)
    }

    fn contract_version(&self, slug: &str) -> Option<ContractVersion> {
        if self.running(slug) {
            Some(ContractVersion::V18)
        } else {
            None
        }
    }

    async fn call(&self, call: GuestCall) -> Result<GuestCallResult, PluginError> {
        let page = matches!(call.handler, Handler::OnHttp | Handler::FillShelf);
        let hold = {
            let mut state = self.state.lock().unwrap();
            state.calls.push(call);
            state.hold_pages.clone().filter(|_| page)
        };
        if let Some(hold) = hold {
            hold.acquire().await.unwrap().forget();
        }
        let mut state = self.state.lock().unwrap();
        Ok(state
            .responses
            .pop_front()
            .unwrap_or_else(|| GuestCallResult::Json(json!({}))))
    }
}

#[derive(Clone, Default)]
struct TestCollection {
    owner: Uuid,
    name: String,
    description: Option<String>,
    kind: String,
    smart_rules: Option<String>,
    items: Vec<Uuid>,
}

#[derive(Default)]
struct HookState {
    media: HashMap<Uuid, MediaItemProjection>,
    external: HashMap<(String, i32), Uuid>,
    progress: HashMap<(Uuid, bool, Uuid), ProgressSnapshot>,
    favorites: HashSet<(Uuid, Uuid)>,
    collections: HashMap<Uuid, TestCollection>,
    requests: HashMap<Uuid, RequestRow>,
    metadata: HashMap<String, MetadataSummary>,
    metadata_offline: bool,
    media_page: Vec<(MediaItemProjection, PageCursor)>,
    library_page: Vec<(LibraryItemProjection, PageCursor)>,
    progress_page: Vec<(PlaybackProgressRow, PageCursor)>,
    watch_rows: Vec<PlaybackProgressRow>,
    media_add_calls: Vec<(Uuid, PreparedAdd)>,
    next_added_id: Option<Uuid>,
    already_in_library: bool,
    in_use: HashSet<Uuid>,
    deleted: Vec<Uuid>,
    ensure_watched_calls: Vec<(Uuid, Option<DateTime<Utc>>)>,
    progress_writes: Vec<ProgressWrite>,
}

#[derive(Default)]
struct TestHooks {
    state: Mutex<HookState>,
}

fn progress_key(user_id: Uuid, content: ContentRef) -> (Uuid, bool, Uuid) {
    match content {
        ContentRef::Movie(id) => (user_id, false, id),
        ContentRef::Episode(id) => (user_id, true, id),
    }
}

fn paginate_test_rows<T: Clone>(
    rows: &[(T, PageCursor)],
    after: Option<PageCursor>,
    updated_since: Option<DateTime<Utc>>,
    limit: usize,
) -> Vec<(T, PageCursor)> {
    rows.iter()
        .filter(|(_, cursor)| {
            updated_since.is_none_or(|since| cursor.updated_at >= since)
                && after.is_none_or(|after| {
                    (cursor.updated_at, cursor.id) > (after.updated_at, after.id)
                })
        })
        .take(limit)
        .cloned()
        .collect()
}

#[async_trait]
impl PlatformHooks for TestHooks {
    async fn media_item_for(
        &self,
        _user: Option<&Principal>,
        id: Uuid,
    ) -> Result<Option<MediaItemProjection>, PluginError> {
        Ok(self.state.lock().unwrap().media.get(&id).cloned())
    }

    async fn visible_media_item(
        &self,
        _user: &Principal,
        id: Uuid,
    ) -> Result<Option<MediaItemProjection>, PluginError> {
        Ok(self.state.lock().unwrap().media.get(&id).cloned())
    }

    async fn media_by_external_ids(
        &self,
        ids: &ExternalIds,
        kind: Option<&str>,
    ) -> Result<Option<Uuid>, PluginError> {
        let state = self.state.lock().unwrap();
        if let Some(tmdb) = ids.tmdb
            && let Some(id) = state.external.get(&("tmdb".to_owned(), tmdb))
            && kind.is_none_or(|k| state.media.get(id).is_some_and(|m| m.item_type == k))
        {
            return Ok(Some(*id));
        }
        Ok(None)
    }

    async fn search_library(
        &self,
        _user: &Principal,
        query: &str,
        _types: &[String],
        limit: usize,
    ) -> Result<Vec<SearchHit>, PluginError> {
        let state = self.state.lock().unwrap();
        Ok(state
            .media
            .values()
            .filter(|m| m.title.to_lowercase().contains(&query.to_lowercase()))
            .take(limit)
            .map(|m| SearchHit {
                kind: "library".to_owned(),
                item_type: m.item_type.clone(),
                title: m.title.clone(),
                year: m.year,
                media_item_id: Some(m.id),
                tmdb_id: m.tmdb_id,
                tvdb_id: m.tvdb_id,
                poster_path: m.poster_path.clone(),
                overview: m.overview.clone(),
                vote_count: None,
            })
            .collect())
    }

    async fn list_media_items_page(
        &self,
        _user: Option<&Principal>,
        after: Option<PageCursor>,
        updated_since: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<(MediaItemProjection, PageCursor)>, PluginError> {
        let state = self.state.lock().unwrap();
        Ok(paginate_test_rows(
            &state.media_page,
            after,
            updated_since,
            limit,
        ))
    }

    async fn list_library_items_page(
        &self,
        _user: Option<&Principal>,
        after: Option<PageCursor>,
        updated_since: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<(LibraryItemProjection, PageCursor)>, PluginError> {
        let state = self.state.lock().unwrap();
        Ok(paginate_test_rows(
            &state.library_page,
            after,
            updated_since,
            limit,
        ))
    }

    async fn list_progress_page(
        &self,
        user_ids: &[Uuid],
        after: Option<PageCursor>,
        updated_since: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<(PlaybackProgressRow, PageCursor)>, PluginError> {
        let state = self.state.lock().unwrap();
        let rows: Vec<_> = state
            .progress_page
            .iter()
            .filter(|(row, _)| user_ids.contains(&row.user_id))
            .cloned()
            .collect();
        Ok(paginate_test_rows(&rows, after, updated_since, limit))
    }

    async fn watch_history(
        &self,
        user_id: Uuid,
        since: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<PlaybackProgressRow>, PluginError> {
        let state = self.state.lock().unwrap();
        Ok(state
            .watch_rows
            .iter()
            .filter(|row| row.user_id == user_id)
            .filter(|row| {
                since.is_none_or(|since| row.last_watched_at.is_some_and(|at| at >= since))
            })
            .take(limit)
            .cloned()
            .collect())
    }

    async fn get_progress(
        &self,
        user_id: Uuid,
        content: ContentRef,
    ) -> Result<Option<ProgressSnapshot>, PluginError> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .progress
            .get(&progress_key(user_id, content))
            .cloned())
    }

    async fn save_progress(
        &self,
        user_id: Uuid,
        content: ContentRef,
        write: &ProgressWrite,
        _origin: &str,
    ) -> Result<(), PluginError> {
        self.state
            .lock()
            .unwrap()
            .progress_writes
            .push(write.clone());
        self.state.lock().unwrap().progress.insert(
            progress_key(user_id, content),
            ProgressSnapshot {
                watched: write.watched,
                position_seconds: write.position_seconds,
                duration_seconds: write.duration_seconds,
            },
        );
        Ok(())
    }

    async fn ensure_watched(
        &self,
        user_id: Uuid,
        content: ContentRef,
        watched_at: Option<DateTime<Utc>>,
        _origin: &str,
    ) -> Result<WatchWriteStatus, PluginError> {
        let mut state = self.state.lock().unwrap();
        state.ensure_watched_calls.push((user_id, watched_at));
        let key = progress_key(user_id, content);
        if state.progress.get(&key).is_some_and(|p| p.watched) {
            return Ok(WatchWriteStatus::AlreadyWatched);
        }
        state.progress.insert(
            key,
            ProgressSnapshot {
                watched: true,
                position_seconds: None,
                duration_seconds: None,
            },
        );
        Ok(WatchWriteStatus::Changed)
    }

    async fn delete_progress(
        &self,
        user_id: Uuid,
        content: ContentRef,
        _origin: &str,
    ) -> Result<(), PluginError> {
        let mut state = self.state.lock().unwrap();
        if state
            .progress
            .remove(&progress_key(user_id, content))
            .is_none()
        {
            return Err(mydia_plugins::PluginError::not_found("progress not found"));
        }
        Ok(())
    }

    async fn is_favorite(
        &self,
        user: &Principal,
        media_item_id: Uuid,
    ) -> Result<bool, PluginError> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .favorites
            .contains(&(user.user_id, media_item_id)))
    }

    async fn add_favorite(
        &self,
        user: &Principal,
        media_item_id: Uuid,
    ) -> Result<FavoriteResult, PluginError> {
        let mut state = self.state.lock().unwrap();
        if !state.media.contains_key(&media_item_id) {
            return Ok(FavoriteResult::NotFound);
        }
        if state.favorites.insert((user.user_id, media_item_id)) {
            Ok(FavoriteResult::Changed)
        } else {
            Ok(FavoriteResult::AlreadyFavorited)
        }
    }

    async fn remove_favorite(
        &self,
        user: &Principal,
        media_item_id: Uuid,
    ) -> Result<(), PluginError> {
        let mut state = self.state.lock().unwrap();
        if state.favorites.remove(&(user.user_id, media_item_id)) {
            Ok(())
        } else {
            Err(mydia_plugins::PluginError::new(
                PluginErrorType::Conflict,
                "favorite was already removed",
            ))
        }
    }

    async fn create_collection(
        &self,
        user: &Principal,
        input: &CollectionInput,
    ) -> Result<Uuid, PluginError> {
        let id = Uuid::new_v4();
        self.state.lock().unwrap().collections.insert(
            id,
            TestCollection {
                owner: user.user_id,
                name: input.name.clone().unwrap_or_default(),
                description: input.description.clone().flatten(),
                kind: input.kind.clone().unwrap_or_else(|| "manual".to_owned()),
                smart_rules: input.smart_rules.clone().flatten(),
                items: Vec::new(),
            },
        );
        Ok(id)
    }

    async fn update_collection(
        &self,
        user: &Principal,
        id: Uuid,
        input: &CollectionInput,
    ) -> Result<(), PluginError> {
        let mut state = self.state.lock().unwrap();
        let Some(collection) = state.collections.get_mut(&id) else {
            return Err(mydia_plugins::PluginError::not_found(
                "collection not found",
            ));
        };
        if collection.owner != user.user_id {
            return Err(mydia_plugins::PluginError::new(
                PluginErrorType::CapabilityDenied,
                "not collection owner",
            ));
        }
        if let Some(name) = &input.name {
            collection.name.clone_from(name);
        }
        if let Some(description) = &input.description {
            collection.description.clone_from(description);
        }
        if let Some(rules) = &input.smart_rules {
            collection.smart_rules.clone_from(rules);
        }
        Ok(())
    }

    async fn delete_collection(&self, user: &Principal, id: Uuid) -> Result<(), PluginError> {
        let mut state = self.state.lock().unwrap();
        match state.collections.get(&id) {
            Some(c) if c.owner == user.user_id => {
                state.collections.remove(&id);
                Ok(())
            }
            _ => Err(mydia_plugins::PluginError::not_found(
                "collection not found",
            )),
        }
    }

    async fn collection_state(
        &self,
        user: &Principal,
        id: Uuid,
    ) -> Result<Option<CollectionSnapshot>, PluginError> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .collections
            .get(&id)
            .filter(|c| c.owner == user.user_id)
            .map(|c| CollectionSnapshot {
                id,
                name: c.name.clone(),
                description: c.description.clone(),
                kind: c.kind.clone(),
                smart_rules: c.smart_rules.clone(),
                is_system: false,
                owner: c.owner,
            }))
    }

    async fn collection_item_ids(
        &self,
        _user: &Principal,
        id: Uuid,
    ) -> Result<Vec<Uuid>, PluginError> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .collections
            .get(&id)
            .map(|c| c.items.clone())
            .unwrap_or_default())
    }

    async fn collection_item_count(&self, _user: &Principal, id: Uuid) -> Result<u64, PluginError> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .collections
            .get(&id)
            .map_or(0, |c| c.items.len() as u64))
    }

    async fn add_collection_items(
        &self,
        user: &Principal,
        id: Uuid,
        media_item_ids: &[Uuid],
    ) -> Result<usize, PluginError> {
        let mut state = self.state.lock().unwrap();
        let Some(collection) = state.collections.get_mut(&id) else {
            return Err(mydia_plugins::PluginError::not_found(
                "collection not found",
            ));
        };
        if collection.owner != user.user_id || collection.kind == "smart" {
            return Err(mydia_plugins::PluginError::invalid_request(
                "collection is not editable",
            ));
        }
        let mut added = 0;
        for item in media_item_ids {
            if !collection.items.contains(item) {
                collection.items.push(*item);
                added += 1;
            }
        }
        Ok(added)
    }

    async fn remove_collection_item(
        &self,
        user: &Principal,
        id: Uuid,
        media_item_id: Uuid,
    ) -> Result<(), PluginError> {
        let mut state = self.state.lock().unwrap();
        let Some(collection) = state.collections.get_mut(&id) else {
            return Err(mydia_plugins::PluginError::not_found(
                "collection not found",
            ));
        };
        if collection.owner != user.user_id || collection.kind == "smart" {
            return Err(mydia_plugins::PluginError::invalid_request(
                "collection is not editable",
            ));
        }
        collection.items.retain(|item| *item != media_item_id);
        Ok(())
    }

    async fn list_user_collections(
        &self,
        user: &Principal,
    ) -> Result<Vec<CollectionRow>, PluginError> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .collections
            .iter()
            .filter(|(_, c)| c.owner == user.user_id)
            .map(|(id, c)| CollectionRow {
                id: *id,
                name: c.name.clone(),
                kind: c.kind.clone(),
                item_count: c.items.len() as u64,
                is_system: false,
                updated_at: None,
            })
            .collect())
    }

    async fn create_request(
        &self,
        _user: &Principal,
        input: &RequestInput,
    ) -> Result<mydia_plugins::hooks::RequestCreateResult, PluginError> {
        let mut state = self.state.lock().unwrap();
        if state.requests.values().any(|r| {
            r.title.eq_ignore_ascii_case(&input.title)
                && r.media_type == input.media_type
                && r.status == "pending"
        }) {
            return Ok(mydia_plugins::hooks::RequestCreateResult::AlreadyRequested);
        }
        let id = Uuid::new_v4();
        state.requests.insert(
            id,
            RequestRow {
                id,
                title: input.title.clone(),
                media_type: input.media_type.clone(),
                status: "pending".to_owned(),
                year: input.year,
                tmdb_id: input.tmdb_id,
                updated_at: Utc::now(),
            },
        );
        Ok(mydia_plugins::hooks::RequestCreateResult::Created(id))
    }

    async fn cancel_request(&self, _user: &Principal, request_id: Uuid) -> Result<(), PluginError> {
        let mut state = self.state.lock().unwrap();
        let Some(row) = state.requests.get_mut(&request_id) else {
            return Err(mydia_plugins::PluginError::not_found("request not found"));
        };
        if row.status != "pending" {
            return Err(mydia_plugins::PluginError::new(
                PluginErrorType::Conflict,
                "request is no longer pending",
            ));
        }
        row.status.clear();
        row.status.push_str("cancelled");
        Ok(())
    }

    async fn list_user_requests(&self, _user: &Principal) -> Result<Vec<RequestRow>, PluginError> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .requests
            .values()
            .cloned()
            .collect())
    }

    async fn resolve_metadata(
        &self,
        target: &mydia_plugins::hooks::MediaRef,
    ) -> Result<Option<MetadataSummary>, PluginError> {
        let state = self.state.lock().unwrap();
        if state.metadata_offline {
            return Err(mydia_plugins::PluginError::new(
                PluginErrorType::NetworkError,
                "metadata relay unavailable",
            ));
        }
        let key = target.tmdb_id.map(|id| format!("tmdb:{id}"));
        Ok(key.and_then(|key| state.metadata.get(&key).cloned()))
    }

    async fn metadata_allowed(
        &self,
        _user: &Principal,
        _summary: &MetadataSummary,
    ) -> Result<bool, PluginError> {
        Ok(true)
    }

    async fn prepare_media_add(
        &self,
        _user: &Principal,
        media_type: &str,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
    ) -> Result<PreparedAdd, PluginError> {
        let state = self.state.lock().unwrap();
        let key = tmdb_id
            .map(|id| format!("tmdb:{id}"))
            .or_else(|| tvdb_id.map(|id| format!("tvdb:{id}")));
        let summary = key
            .as_deref()
            .and_then(|key| state.metadata.get(key))
            .cloned();
        Ok(PreparedAdd {
            media_type: media_type.to_owned(),
            title: summary
                .as_ref()
                .map_or_else(|| "Unknown".to_owned(), |m| m.title.clone()),
            original_title: None,
            year: summary.as_ref().and_then(|m| m.year),
            poster_path: summary.as_ref().and_then(|m| m.poster_path.clone()),
            tmdb_id,
            tvdb_id,
            imdb_id: None,
            metadata_json: None,
            metadata_source: None,
            defaults: mydia_library::add_defaults::AddDefaults::default(),
        })
    }

    async fn execute_media_add(
        &self,
        user: &Principal,
        prepared: &PreparedAdd,
    ) -> Result<MediaAddResult, PluginError> {
        let mut state = self.state.lock().unwrap();
        state.media_add_calls.push((user.user_id, prepared.clone()));
        let media_item_id = state
            .next_added_id
            .unwrap_or_else(|| Uuid::parse_str("11111111-1111-1111-1111-111111111111").unwrap());
        if !state.already_in_library {
            state.media.insert(
                media_item_id,
                MediaItemProjection {
                    id: media_item_id,
                    item_type: prepared.media_type.clone(),
                    title: prepared.title.clone(),
                    year: prepared.year,
                    tmdb_id: prepared.tmdb_id,
                    tvdb_id: prepared.tvdb_id,
                    ..MediaItemProjection::default()
                },
            );
        }
        Ok(MediaAddResult {
            media_item_id,
            already_in_library: state.already_in_library,
        })
    }

    async fn media_item_in_use(
        &self,
        _user_id: Uuid,
        media_item_id: Uuid,
    ) -> Result<bool, PluginError> {
        Ok(self.state.lock().unwrap().in_use.contains(&media_item_id))
    }

    async fn delete_media_item(&self, media_item_id: Uuid) -> Result<(), PluginError> {
        let mut state = self.state.lock().unwrap();
        if state.media.remove(&media_item_id).is_none() {
            return Err(PluginError::not_found("media item not found"));
        }
        state.deleted.push(media_item_id);
        Ok(())
    }
}

struct Fixture {
    service: PluginsService,
    runtime: Arc<FakeRuntime>,
    hooks: Arc<TestHooks>,
    db: TestDb,
    clock: Arc<FixedClock>,
    events: EventBus,
    config: ConfigHandle,
}

async fn fixture(backend: mydia_db::Backend, yaml: Option<&str>) -> Fixture {
    fixture_env(backend, yaml, &[]).await
}

async fn fixture_env(
    backend: mydia_db::Backend,
    yaml: Option<&str>,
    extra_env: &[(&str, &str)],
) -> Fixture {
    let test_db = TestDb::migrated(backend).await;
    let mut env = HashMap::from([
        ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
        ("GUARDIAN_SECRET_KEY".to_owned(), SECRET.to_owned()),
        ("SECRET_KEY_BASE".to_owned(), format!("{SECRET}{SECRET}")),
    ]);
    for (key, value) in extra_env {
        env.insert((*key).to_owned(), (*value).to_owned());
    }
    let config_file = if let Some(content) = yaml {
        let path = std::env::temp_dir().join(format!("mydia-plugins-{}.yml", Uuid::new_v4()));
        std::fs::write(&path, content).unwrap();
        path
    } else {
        PathBuf::from("/nonexistent/mydia-plugins-config.yml")
    };
    let opts = LoadOptions { config_file, env };
    let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
    let clock = Arc::new(FixedClock::new(
        DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
    ));
    let events = EventBus::new(32);
    let runtime = Arc::new(FakeRuntime::default());
    let hooks = Arc::new(TestHooks::default());
    let service = PluginsService::new(
        test_db.db().clone(),
        config.clone(),
        events.clone(),
        clock.clone(),
        hooks.clone(),
        runtime.clone(),
    );
    Fixture {
        service,
        runtime,
        hooks,
        db: test_db,
        clock,
        events,
        config,
    }
}

impl Fixture {
    fn db_conn(&self) -> &Db {
        self.db.db()
    }

    async fn user(&self, role: Role) -> (Uuid, Principal) {
        let accounts = Accounts::new(
            self.db.db().clone(),
            self.clock.clone(),
            self.events.clone(),
        );
        let user = accounts
            .create_user(NewUser {
                username: format!("u{}", &Uuid::new_v4().simple().to_string()[..8]),
                email: Some(format!("u{}@example.com", Uuid::new_v4().simple())),
                display_name: None,
                role,
                password: Some("password1".to_owned()),
            })
            .await
            .unwrap();
        let principal = Principal::new(
            user.id,
            user.role,
            Restrictions::default(),
            None,
            AuthMethod::Session,
        );
        (user.id, principal)
    }
}

fn basic_manifest(slug: &str, extra: Value) -> Value {
    let mut manifest = json!({
        "slug": slug,
        "name": "Test Plugin",
        "version": "1.0.0",
        "description": "A test plugin",
        "author": "Mydia",
        "capabilities": {"events:subscribe": ["media_item.added"]}
    });
    if let (Some(base), Some(extra)) = (manifest.as_object_mut(), extra.as_object()) {
        for (k, v) in extra {
            base.insert(k.clone(), v.clone());
        }
    }
    manifest
}

fn page_manifest(slug: &str) -> Value {
    basic_manifest(
        slug,
        json!({
            "capabilities": {
                "events:subscribe": ["media_item.added"],
                "surfaces:page": true,
                "surfaces:write": ["collections:favorite", "playback:watched", "collections:write"]
            },
            "page": {"title": "Test Page", "icon": "hero-film"}
        }),
    )
}

fn shelf_manifest(slug: &str) -> Value {
    basic_manifest(
        slug,
        json!({
            "capabilities": {
                "events:subscribe": ["media_item.added"],
                "surfaces:shelf": true,
                "data:read": ["media_item"]
            },
            "shelves": [{
                "key": "recommended",
                "title": "Recommended",
                "placement": "home",
                "scope": "user",
                "ttl_seconds": 7200,
                "refresh_on": ["media_item.added"]
            }]
        }),
    )
}

#[tokio::test]
async fn sideload_lifecycle_and_settings_recompute_http_grant() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "test-plugin";
        let manifest = basic_manifest(
            slug,
            json!({
                "capabilities": {
                        "events:subscribe": ["media_item.added"],
                        "net:http": ["api.example.com"]
                    },
                    "settings_schema": [
                        {"key": "url", "type": "url", "label": "URL", "grants_host": true}
                    ]
            }),
        );
        let out = f
            .service
            .install_sideload(manifest, b"fake-wasm".to_vec(), false, None)
            .await
            .unwrap();
        assert!(matches!(out, Activation::Inactive));
        assert!(!f.service.registry().registered(slug));
        assert!(!f.runtime.running(slug));
        let config = f.service.fetch_config(slug).await.unwrap();
        assert!(!config.enabled);
        assert!(config.granted_capabilities.is_empty());

        let out = f.service.approve(slug).await.unwrap();
        assert!(matches!(out, Activation::Active(_)));
        assert!(f.service.registry().registered(slug));
        assert!(f.runtime.running(slug));
        let plugin = f.service.registry().lookup(slug).unwrap();
        assert_eq!(
            plugin.granted_capabilities.get("net:http"),
            Some(&json!(["api.example.com"]))
        );

        let updated = f
            .service
            .update_settings(
                slug,
                json!({"url": "https://self.example.net/api"})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .await
            .unwrap();
        assert_eq!(
            updated.granted_capabilities.get("net:http"),
            Some(&json!(["api.example.com", "self.example.net"]))
        );
        let err = f
            .service
            .update_settings(
                slug,
                json!({"url": "not-a-url"}).as_object().unwrap().clone(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind, PluginErrorType::InvalidRequest);

        f.service.revoke(slug).await.unwrap();
        assert!(!f.service.registry().registered(slug));
        assert!(!f.runtime.running(slug));
        assert!(!f.service.fetch_config(slug).await.unwrap().enabled);

        f.service.remove(slug).await.unwrap();
        assert!(f.service.get_config(slug).await.unwrap().is_none());
    }
}

#[tokio::test]
async fn kv_store_enforces_quotas_and_link_prefix_sweep() {
    for backend in backends() {
        let f = fixture(
            backend,
            Some("plugins:\n  store_max_keys: 3\n  store_max_bytes: 100000\n"),
        )
        .await;
        assert_eq!(
            mydia_plugins::service::plugin_settings(&f.config).store_max_keys,
            3
        );
        let settings = mydia_plugins::service::plugin_settings(&f.config);
        let slug = "kv-plugin";
        let manifest = basic_manifest(
            slug,
            json!({"capabilities": {
                "events:subscribe": ["media_item.added"],
                "state:kv": true
            }}),
        );
        let out = f
            .service
            .install_sideload(manifest, b"fake-wasm".to_vec(), true, None)
            .await
            .unwrap();
        assert!(matches!(out, Activation::Active(_)));
        let instance = instances::default_instance(f.db_conn(), slug)
            .await
            .unwrap()
            .unwrap();

        let link_id = Uuid::new_v4();
        let link_key = format!("link/{link_id}/state");
        let conn_key = format!("conn/{link_id}/watermark");
        kv::set(f.db_conn(), &settings, instance.id, "a", "1")
            .await
            .unwrap();
        kv::set_many(
            f.db_conn(),
            &settings,
            instance.id,
            vec![
                (link_key.clone(), "x".to_owned()),
                (conn_key, "y".to_owned()),
            ],
        )
        .await
        .unwrap();
        let third = kv::set(f.db_conn(), &settings, instance.id, "b", "2")
            .await
            .unwrap_err();
        assert_eq!(third.kind, PluginErrorType::CapabilityDenied);
        assert!(third.message.contains("store quota exceeded"));
        // Overwriting an existing key is allowed.
        kv::set(f.db_conn(), &settings, instance.id, "a", "3")
            .await
            .unwrap();
        assert_eq!(
            kv::get(f.db_conn(), instance.id, "a")
                .await
                .unwrap()
                .as_deref(),
            Some("3")
        );
        let listed = kv::list(f.db_conn(), instance.id, "link/", None)
            .await
            .unwrap();
        assert_eq!(listed.entries, vec![(link_key.clone(), "x".to_owned())]);
        assert_eq!(
            kv::delete_link_prefix(f.db_conn(), instance.id, link_id)
                .await
                .unwrap(),
            2
        );
        let remaining = kv::list(f.db_conn(), instance.id, "", None).await.unwrap();
        assert_eq!(
            remaining
                .entries
                .into_iter()
                .map(|(k, _)| k)
                .collect::<Vec<_>>(),
            vec!["a".to_owned()]
        );
    }
}

#[tokio::test]
async fn logs_recent_query_and_prune() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "log-plugin";
        for (level, message) in [
            ("debug", "debug line"),
            ("info", "needle found"),
            ("warn", "needle warning"),
        ] {
            logs::create(
                f.db_conn(),
                f.clock.as_ref(),
                NewLog {
                    plugin_config_id: None,
                    slug: slug.to_owned(),
                    invocation_id: "inv-1".to_owned(),
                    source: "guest".to_owned(),
                    level: level.to_owned(),
                    message: Some(message.to_owned()),
                    metadata: Some(json!({"k": "v"})),
                    test_run: false,
                    instance_id: None,
                },
            )
            .await
            .unwrap();
        }
        let recent = logs::recent(f.db_conn(), slug, Some("warn"), Some("needle"), 10)
            .await
            .unwrap();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].level, "warn");
        let all = logs::recent(f.db_conn(), slug, None, None, 10)
            .await
            .unwrap();
        assert_eq!(all.len(), 3);

        let old = plugin_logs::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            plugin_config_id: Set(None),
            slug: Set(slug.to_owned()),
            invocation_id: Set("old-inv".to_owned()),
            source: Set("guest".to_owned()),
            level: Set("info".to_owned()),
            message: Set(Some("old".to_owned())),
            metadata: Set(Some("{}".to_owned())),
            test_run: Set(false),
            inserted_at: Set(mydia_db::types::UtcMicros::new(
                f.clock.now() - chrono::TimeDelta::days(30),
            )),
            instance_id: Set(None),
        };
        old.insert(f.db_conn().conn()).await.unwrap();
        let deleted = logs::prune(f.db_conn(), f.clock.now(), 7, 100)
            .await
            .unwrap();
        assert_eq!(deleted, 1);
    }
}

#[tokio::test]
async fn page_writes_pending_confirm_grant_and_journal_undo() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "page-plugin";
        let manifest = page_manifest(slug);
        f.service
            .install_sideload(manifest, b"fake-wasm".to_vec(), true, None)
            .await
            .unwrap();
        let (user_id, principal) = f.user(Role::User).await;
        let movie_id = Uuid::new_v4();
        {
            let mut state = f.hooks.state.lock().unwrap();
            state.media.insert(
                movie_id,
                MediaItemProjection {
                    id: movie_id,
                    item_type: "movie".to_owned(),
                    title: "Test Movie".to_owned(),
                    year: Some(2026),
                    tmdb_id: Some(42),
                    ..MediaItemProjection::default()
                },
            );
            state.external.insert(("tmdb".to_owned(), 42), movie_id);
        }
        let ctx = HostContext::new(slug, None, Handler::OnHttp, "inv-1")
            .with_user(user_id, "user", "sess-1");

        // Without a grant, a write is parked as pending.
        let outcome = f
            .service
            .page_add_favorite(&ctx, json!({"tmdb-id": 42}))
            .await
            .unwrap();
        let WriteOutcome::NeedsConfirmation(pending_id) = outcome else {
            panic!("expected pending confirmation, got {outcome:?}");
        };
        let pending = f
            .service
            .pending(slug, user_id, "sess-1", &[])
            .await
            .unwrap();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].description.contains("Test Movie"));

        // Confirm with a standing grant; the write executes and is journaled.
        let results = f
            .service
            .confirm_pending(slug, &principal, "sess-1", &[pending_id], "always")
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["ok"], json!(true));
        assert!(
            f.hooks
                .state
                .lock()
                .unwrap()
                .favorites
                .contains(&(user_id, movie_id))
        );
        let choices = grants::allowed_choices(f.db_conn(), slug, "user")
            .await
            .unwrap();
        assert!(choices.contains(&"always".to_owned()));
        assert!(
            grants::granted(
                f.db_conn(),
                slug,
                user_id,
                "user",
                "collections:favorite",
                "other"
            )
            .await
            .unwrap()
        );
        // Confirming the same ids again refuses them (claimed once).
        let again = f
            .service
            .confirm_pending(slug, &principal, "sess-1", &[pending_id], "always")
            .await
            .unwrap_err();
        assert_eq!(again.kind, PluginErrorType::InvalidRequest);

        // The next favorite write executes immediately under the standing grant.
        let done = f
            .service
            .page_add_favorite(&ctx, json!({"tmdb-id": 42}))
            .await
            .unwrap();
        assert!(matches!(done, WriteOutcome::Done(_)));

        // The no-op second write adds no journal entry; undoing the first
        // restores the favorite.
        let entries = f.service.journal_list(slug, user_id, 10).await.unwrap();
        assert_eq!(entries.len(), 1);
        let entry = entries
            .iter()
            .find(|e| e.status == "applied")
            .unwrap()
            .clone();
        let undone = f
            .service
            .journal_undo_entry(&principal, entry.id)
            .await
            .unwrap();
        assert_eq!(undone.status, "undone");
        assert!(
            !f.hooks
                .state
                .lock()
                .unwrap()
                .favorites
                .contains(&(user_id, movie_id))
        );
        let err = f
            .service
            .journal_undo_entry(&principal, entry.id)
            .await
            .unwrap_err();
        assert!(matches!(err, UndoError::AlreadyUndone));

        // Denying a pending write drops it.
        let outcome = f
            .service
            .page_collection_create(&ctx, json!({"name": "Watchlist"}))
            .await
            .unwrap();
        let WriteOutcome::NeedsConfirmation(collection_pending) = outcome else {
            panic!("expected pending collection confirmation");
        };
        f.service
            .deny_pending(slug, user_id, "sess-1", &[collection_pending])
            .await
            .unwrap();
        assert!(
            f.service
                .pending(slug, user_id, "sess-1", &[])
                .await
                .unwrap()
                .is_empty()
        );
    }
}

#[tokio::test]
async fn watch_state_write_and_undo_round_trip() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "watch-plugin";
        f.service
            .install_sideload(page_manifest(slug), b"fake-wasm".to_vec(), true, None)
            .await
            .unwrap();
        let (user_id, principal) = f.user(Role::User).await;
        let movie_id = Uuid::new_v4();
        {
            let mut state = f.hooks.state.lock().unwrap();
            state.media.insert(
                movie_id,
                MediaItemProjection {
                    id: movie_id,
                    item_type: "movie".to_owned(),
                    title: "Watch Milestone".to_owned(),
                    tmdb_id: Some(77),
                    ..MediaItemProjection::default()
                },
            );
            state.external.insert(("tmdb".to_owned(), 77), movie_id);
        }
        let ctx = HostContext::new(slug, None, Handler::OnHttp, "inv-w")
            .with_user(user_id, "user", "sess-w");
        let outcome = f
            .service
            .page_mark_watched_state(&ctx, json!({"tmdb-id": 77, "watched": true}))
            .await
            .unwrap();
        let WriteOutcome::NeedsConfirmation(pending_id) = outcome else {
            panic!("expected pending watch confirmation");
        };
        let results = f
            .service
            .confirm_pending(slug, &principal, "sess-w", &[pending_id], "always")
            .await
            .unwrap();
        assert_eq!(results[0]["ok"], json!(true));
        assert!(
            f.hooks
                .state
                .lock()
                .unwrap()
                .progress
                .get(&(user_id, false, movie_id))
                .is_some_and(|p| p.watched)
        );
        let entries = f.service.journal_list(slug, user_id, 10).await.unwrap();
        let entry = entries.into_iter().next().unwrap();
        f.service
            .journal_undo_entry(&principal, entry.id)
            .await
            .unwrap();
        assert!(
            !f.hooks
                .state
                .lock()
                .unwrap()
                .progress
                .contains_key(&(user_id, false, movie_id))
        );
    }
}

#[tokio::test]
async fn shelves_fill_verify_rate_add_and_stale_refresh() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "shelf-plugin";
        f.service
            .install_sideload(shelf_manifest(slug), b"fake-wasm".to_vec(), true, None)
            .await
            .unwrap();
        let (user_id, _principal) = f.user(Role::User).await;
        {
            let mut state = f.hooks.state.lock().unwrap();
            for id in 1..=6 {
                state.metadata.insert(
                    format!("tmdb:{id}"),
                    MetadataSummary {
                        title: format!("Movie {id}"),
                        year: Some(2020 + id),
                        poster_path: Some(format!("/p{id}.jpg")),
                        media_type: "movie".to_owned(),
                        content_rating: Some("PG".to_owned()),
                        provider: "tmdb".to_owned(),
                        provider_id: id.to_string(),
                        genres: vec!["Action".to_owned()],
                        origin_country: vec!["US".to_owned()],
                        original_language: Some("en".to_owned()),
                    },
                );
            }
        }
        let views = f.service.shelves_for_user(user_id, "home").await.unwrap();
        assert_eq!(views.len(), 1);
        assert!(views[0].stale);
        assert!(views[0].items.is_empty());
        let shelf_id = views[0].shelf.id;
        f.runtime.push(GuestCallResult::Shelf(vec![
            json!({"item": {"media_type": "movie", "tmdb_id": 1}, "reason": "  first\n pick "}),
            json!({"item": {"media_type": "movie", "tmdb_id": 2}, "reason": "second"}),
            json!({"item": {"media_type": "movie", "tmdb_id": 3}, "reason": "third"}),
            json!({"item": {"media_type": "movie", "tmdb_id": 3}, "reason": "duplicate"}),
            json!({"item": {"media_type": "movie", "tmdb_id": 4}, "reason": "fourth"}),
        ]));
        let outcome = f.service.fill_shelf(shelf_id).await.unwrap();
        assert_eq!(outcome, ShelfFillOutcome::Filled);
        let views = f.service.shelves_for_user(user_id, "home").await.unwrap();
        assert!(!views[0].stale);
        assert_eq!(views[0].items.len(), 4);
        assert_eq!(views[0].items[0].title, "Movie 1");
        assert_eq!(views[0].items[0].reason.as_deref(), Some("first pick"));

        // Rate a shelf item down: it is removed and recorded as dismissal.
        let item = views[0].items[0].clone();
        let rated = shelves::rate_item(f.db_conn(), f.clock.as_ref(), user_id, item.id, "down")
            .await
            .unwrap();
        assert_eq!(rated.id, item.id);
        let views = f.service.shelves_for_user(user_id, "home").await.unwrap();
        assert_eq!(views[0].items.len(), 3);
        assert!(views[0].items.iter().all(|i| i.provider_id != 1));
        // Next fill excludes the rated title.
        f.runtime.push(GuestCallResult::Shelf(vec![
            json!({"item": {"media_type": "movie", "tmdb_id": 1}, "reason": "seen"}),
            json!({"item": {"media_type": "movie", "tmdb_id": 2}, "reason": "b"}),
            json!({"item": {"media_type": "movie", "tmdb_id": 5}, "reason": "c"}),
            json!({"item": {"media_type": "movie", "tmdb_id": 6}, "reason": "d"}),
        ]));
        let outcome = f.service.fill_shelf(shelf_id).await.unwrap();
        assert_eq!(outcome, ShelfFillOutcome::Filled);
        let views = f.service.shelves_for_user(user_id, "home").await.unwrap();
        assert_eq!(views[0].items.len(), 3);
        assert!(views[0].items.iter().all(|i| i.provider_id != 1));

        // An event in refresh_on marks a filled shelf stale.
        let event = mydia_plugins::service::PluginEvent {
            event_type: "media_item.added".to_owned(),
            category: Some("media".to_owned()),
            severity: Some("info".to_owned()),
            actor_type: Some("user".to_owned()),
            actor_id: Some(user_id.to_string()),
            resource_type: Some("media_item".to_owned()),
            resource_id: Some(Uuid::new_v4().to_string()),
            metadata: json!({}),
            origin: None,
        };
        let marked_at = f.clock.now();
        shelves::mark_stale(f.db_conn(), f.service.registry(), &event, marked_at)
            .await
            .unwrap();
        let views = f.service.shelves_for_user(user_id, "home").await.unwrap();
        // The debounce (1 hour after the fill) pulls stale_at earlier than the
        // 2 hour TTL, but the shelf is not stale yet.
        assert!(!views[0].stale);
        assert_eq!(
            views[0].shelf.stale_at,
            Some(f.clock.now() + chrono::TimeDelta::seconds(3600))
        );
        f.clock.advance(chrono::TimeDelta::seconds(3600));
        let views = f.service.shelves_for_user(user_id, "home").await.unwrap();
        assert!(views[0].stale);
    }
}

#[tokio::test]
async fn shelf_writes_stamp_updated_at_from_the_injected_clock() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "shelf-plugin";
        f.service
            .install_sideload(shelf_manifest(slug), b"fake-wasm".to_vec(), true, None)
            .await
            .unwrap();
        let (user_id, _principal) = f.user(Role::User).await;
        {
            let mut state = f.hooks.state.lock().unwrap();
            for id in 1..=4 {
                state.metadata.insert(
                    format!("tmdb:{id}"),
                    MetadataSummary {
                        title: format!("Movie {id}"),
                        year: Some(2020 + id),
                        poster_path: None,
                        media_type: "movie".to_owned(),
                        content_rating: Some("PG".to_owned()),
                        provider: "tmdb".to_owned(),
                        provider_id: id.to_string(),
                        genres: vec![],
                        origin_country: vec![],
                        original_language: None,
                    },
                );
            }
        }
        let views = f.service.shelves_for_user(user_id, "home").await.unwrap();
        let shelf_id = views[0].shelf.id;

        // A fill (claim, then mark filled) stamps the clock's time.
        f.clock.advance(chrono::TimeDelta::days(3));
        f.runtime.push(GuestCallResult::Shelf(
            (1..=4)
                .map(|id| json!({"item": {"media_type": "movie", "tmdb_id": id}}))
                .collect(),
        ));
        let outcome = f.service.fill_shelf(shelf_id).await.unwrap();
        assert_eq!(outcome, ShelfFillOutcome::Filled);
        let shelf = shelves::get_shelf(f.db_conn(), shelf_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(shelf.updated_at, f.clock.now());
        assert_eq!(shelf.filled_at, Some(f.clock.now()));
    }
}

#[tokio::test]
async fn undo_rating_publishes_shelf_updated() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "shelf-undo-plugin";
        f.service
            .install_sideload(shelf_manifest(slug), b"fake-wasm".to_vec(), true, None)
            .await
            .unwrap();
        let (user_id, _principal) = f.user(Role::User).await;
        {
            let mut state = f.hooks.state.lock().unwrap();
            for id in 1..=6 {
                state.metadata.insert(
                    format!("tmdb:{id}"),
                    MetadataSummary {
                        title: format!("Movie {id}"),
                        year: Some(2020 + id),
                        poster_path: Some(format!("/p{id}.jpg")),
                        media_type: "movie".to_owned(),
                        content_rating: Some("PG".to_owned()),
                        provider: "tmdb".to_owned(),
                        provider_id: id.to_string(),
                        genres: vec!["Action".to_owned()],
                        origin_country: vec!["US".to_owned()],
                        original_language: Some("en".to_owned()),
                    },
                );
            }
        }
        let shelf_id = f.service.shelves_for_user(user_id, "home").await.unwrap()[0]
            .shelf
            .id;
        f.runtime.push(GuestCallResult::Shelf(vec![
            json!({"item": {"media_type": "movie", "tmdb_id": 1}, "reason": "first"}),
            json!({"item": {"media_type": "movie", "tmdb_id": 2}, "reason": "second"}),
            json!({"item": {"media_type": "movie", "tmdb_id": 3}, "reason": "third"}),
        ]));
        assert_eq!(
            f.service.fill_shelf(shelf_id).await.unwrap(),
            ShelfFillOutcome::Filled
        );
        let item = f.service.shelves_for_user(user_id, "home").await.unwrap()[0].items[0].clone();
        shelves::rate_item(f.db_conn(), f.clock.as_ref(), user_id, item.id, "down")
            .await
            .unwrap();

        let mut shelf_events = f.events.subscribe::<mydia_plugins::events::ShelfUpdated>();

        // A foreign user's undo, and a card of a shelf that no longer exists,
        // are refused and publish nothing.
        assert!(
            !shelves::undo_rating(
                f.db_conn(),
                &f.events,
                f.clock.as_ref(),
                Uuid::new_v4(),
                &item
            )
            .await
            .unwrap()
        );
        let gone = mydia_plugins::shelves::ShelfItemRecord {
            shelf_id: Uuid::new_v4(),
            ..item.clone()
        };
        assert!(
            !shelves::undo_rating(f.db_conn(), &f.events, f.clock.as_ref(), user_id, &gone)
                .await
                .unwrap()
        );
        assert!(shelf_events.try_recv().is_err());

        // The owner's undo restores the card and publishes shelf_updated.
        assert!(
            shelves::undo_rating(f.db_conn(), &f.events, f.clock.as_ref(), user_id, &item)
                .await
                .unwrap()
        );
        let updated = shelf_events
            .try_recv()
            .expect("undo publishes shelf_updated");
        assert_eq!(updated.user_id, user_id);
        assert_eq!(updated.shelf_id, shelf_id);
        assert!(shelf_events.try_recv().is_err());
        let views = f.service.shelves_for_user(user_id, "home").await.unwrap();
        assert!(views[0].items.iter().any(|i| i.id == item.id));

        // After a refill the card is not restored, but Elixir still broadcasts.
        shelves::rate_item(f.db_conn(), f.clock.as_ref(), user_id, item.id, "down")
            .await
            .unwrap();
        f.clock.advance(chrono::TimeDelta::seconds(1));
        f.runtime.push(GuestCallResult::Shelf(vec![
            json!({"item": {"media_type": "movie", "tmdb_id": 4}, "reason": "a"}),
            json!({"item": {"media_type": "movie", "tmdb_id": 5}, "reason": "b"}),
            json!({"item": {"media_type": "movie", "tmdb_id": 6}, "reason": "c"}),
        ]));
        assert_eq!(
            f.service.fill_shelf(shelf_id).await.unwrap(),
            ShelfFillOutcome::Filled
        );
        let refilled = shelf_events
            .try_recv()
            .expect("fill publishes shelf_updated");
        assert_eq!(refilled.shelf_id, shelf_id);
        assert!(
            !shelves::undo_rating(f.db_conn(), &f.events, f.clock.as_ref(), user_id, &item)
                .await
                .unwrap()
        );
        let updated = shelf_events
            .try_recv()
            .expect("a not-restored undo still publishes shelf_updated");
        assert_eq!(updated.user_id, user_id);
        assert_eq!(updated.shelf_id, shelf_id);
        assert!(shelf_events.try_recv().is_err());
        let views = f.service.shelves_for_user(user_id, "home").await.unwrap();
        assert!(views[0].items.iter().all(|i| i.id != item.id));
    }
}

#[derive(Debug, Clone)]
struct RawEnvelope(Value);

impl Serialize for RawEnvelope {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl Event for RawEnvelope {
    const TOPIC: &'static str = "activity.created";
    fn audience(&self) -> Audience {
        Audience::Nobody
    }
}

async fn wait_for_calls(f: &Fixture, count: usize) {
    for _ in 0..200 {
        if f.runtime.state.lock().unwrap().calls.len() >= count {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!(
        "expected {count} guest calls, got {}",
        f.runtime.state.lock().unwrap().calls.len()
    );
}

fn activity_view_event(event_type: &str, user_id: Uuid, title: &str) -> Value {
    json!({
        "event": {
            "id": Uuid::new_v4().to_string(),
            "category": "media",
            "type": event_type,
            "actor_type": "user",
            "actor_id": user_id.to_string(),
            "actor_label": "User",
            "resource_type": "media_item",
            "resource_id": Uuid::new_v4().to_string(),
            "severity": "info",
            "metadata": {"title": title},
            "inserted_at": "2026-01-01T00:00:00Z",
        }
    })
}

#[tokio::test]
async fn dispatcher_dispatches_only_stored_activity_entries() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "event-plugin";
        f.service
            .install_sideload(
                basic_manifest(
                    slug,
                    json!({
                        "capabilities": {
                            "events:subscribe": [
                                "media_item.added",
                                "media_item.updated",
                                "download.completed",
                                "media_request.created"
                            ]
                        }
                    }),
                ),
                b"fake-wasm".to_vec(),
                true,
                None,
            )
            .await
            .unwrap();
        let (user_id, _) = f.user(Role::User).await;
        f.service.start_dispatcher();
        let resource_id = Uuid::new_v4();

        // The pre-insert ActivityRecord never dispatches: Elixir dispatches
        // only `{:event_created, ...}`, broadcast once the row is stored (an
        // entry that fails to insert never reaches plugins).
        f.events.publish(mydia_events::activity::ActivityRecord {
            category: "media".to_owned(),
            kind: "media_item.added".to_owned(),
            actor_type: Some("user".to_owned()),
            actor_id: Some(user_id.to_string()),
            resource_type: Some("media_item".to_owned()),
            resource_id: Some(resource_id),
            severity: mydia_events::activity::Severity::Info,
            metadata: json!({"title": "Arrival"}),
        });
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert_eq!(
            f.runtime.state.lock().unwrap().calls.len(),
            0,
            "an activity.record that was not stored must not dispatch"
        );

        // The stored `{"event": {...}}` entry dispatches, once.
        f.events.publish(RawEnvelope(json!({
            "event": {
                "id": Uuid::new_v4().to_string(),
                "category": "media",
                "type": "media_item.added",
                "actor_type": "user",
                "actor_id": user_id.to_string(),
                "actor_label": "User",
                "resource_type": "media_item",
                "resource_id": resource_id.to_string(),
                "severity": "info",
                "metadata": {"title": "Arrival"},
                "inserted_at": "2026-01-01T00:00:00Z",
            }
        })));
        wait_for_calls(&f, 1).await;
        {
            let state = f.runtime.state.lock().unwrap();
            let call = &state.calls[0];
            assert_eq!(call.handler, Handler::OnEvent);
            assert_eq!(call.payload["event"], "media_item.added");
            assert_eq!(call.payload["metadata"]["title"], "Arrival");
            assert_eq!(call.payload["category"], "media");
            assert_eq!(call.payload["severity"], "info");
            assert!(call.payload.get("config").is_some());
            assert!(call.instance_id.is_some());
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(f.runtime.state.lock().unwrap().calls.len(), 1);

        // A second stored entry dispatches again, using the nested
        // `event.type`.
        f.events.publish(RawEnvelope(activity_view_event(
            "download.completed",
            user_id,
            "Release",
        )));
        wait_for_calls(&f, 2).await;
        assert_eq!(
            f.runtime.state.lock().unwrap().calls[1].payload["event"],
            "download.completed"
        );

        // Not in the v1 catalog: ignored.
        f.events.publish(RawEnvelope(activity_view_event(
            "media_file.pruned",
            user_id,
            "x",
        )));
        // Originated by the plugin itself: suppressed.
        let mut own = activity_view_event("media_item.updated", user_id, "y");
        own["event"]["metadata"]["origin"] = json!(format!("plugin:{slug}:inst"));
        f.events.publish(RawEnvelope(own));
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(f.runtime.state.lock().unwrap().calls.len(), 2);

        f.events.publish(RawEnvelope(activity_view_event(
            "media_request.created",
            user_id,
            "Requested",
        )));
        wait_for_calls(&f, 3).await;
        assert_eq!(
            f.runtime.state.lock().unwrap().calls[2].payload["event"],
            "media_request.created"
        );

        f.service.stop_dispatcher();
    }
}

#[tokio::test]
async fn dispatcher_marks_shelves_stale_for_real_activity_records() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "shelf-dispatch";
        f.service
            .install_sideload(
                basic_manifest(
                    slug,
                    json!({
                        "capabilities": {"events:subscribe": ["media_item.added"], "surfaces:shelf": true, "data:read": ["media_item"]},
                        "shelves": [{
                            "key": "recommended",
                            "title": "Recommended",
                            "placement": "home",
                            "scope": "user",
                            "ttl_seconds": 7200,
                            "refresh_on": ["media_item.added"]
                        }]
                    }),
                ),
                b"fake-wasm".to_vec(),
                true,
                None,
            )
            .await
            .unwrap();
        let (user_id, _) = f.user(Role::User).await;
        let shelf_id = f.service.shelves_for_user(user_id, "home").await.unwrap()[0]
            .shelf
            .id;
        f.runtime.push(GuestCallResult::Shelf(vec![
            json!({"item": {"media_type": "movie", "tmdb_id": 1}}),
        ]));
        f.service.fill_shelf(shelf_id).await.unwrap();
        f.service.start_dispatcher();

        f.events.publish(RawEnvelope(activity_view_event(
            "media_item.added",
            user_id,
            "Fresh",
        )));
        for _ in 0..200 {
            let views = f.service.shelves_for_user(user_id, "home").await.unwrap();
            if views[0].shelf.stale_at.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let views = f.service.shelves_for_user(user_id, "home").await.unwrap();
        assert!(
            views[0].shelf.stale_at.is_some(),
            "dispatcher should mark the shelf stale"
        );
        wait_for_calls(&f, 1).await;
        f.service.stop_dispatcher();
    }
}

#[tokio::test]
async fn report_sync_run_records_a_media_server_sync_run() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "sync-run-plugin";
        f.service
            .install_sideload(
                basic_manifest(slug, json!({})),
                b"fake-wasm".to_vec(),
                true,
                None,
            )
            .await
            .unwrap();
        let instance = instances::default_instance(f.db_conn(), slug)
            .await
            .unwrap()
            .unwrap();
        let ctx = HostContext::new(slug, Some(instance.id), Handler::OnSchedule, "inv-sync");
        let message = "x".repeat(600);
        f.service
            .host_report_sync_run(
                &ctx,
                json!({
                    "started-at": "2026-01-02T03:04:05.678Z",
                    "finished-at": "2026-01-02T04:05:06+02:00",
                    "status": "partial",
                    "pulled": 2,
                    "pushed": 1,
                    "skipped": 0,
                    "errors": 1,
                    "message": message,
                }),
            )
            .await
            .unwrap();
        let servers = mydia_media_servers::MediaServers::new(
            f.db.db().clone(),
            f.config.clone(),
            f.events.clone(),
            f.clock.clone(),
            Arc::new(mydia_jobs::Jobs::new(f.db.db().clone(), f.clock.clone())),
        );
        let runs = servers
            .list_sync_runs(&mydia_media_servers::SyncRunFilter {
                provider: Some(format!("plugin:{slug}")),
                provider_instance_id: Some(instance.id.to_string()),
                ..mydia_media_servers::SyncRunFilter::default()
            })
            .await
            .unwrap();
        assert_eq!(runs.len(), 1);
        let run = &runs[0];
        assert_eq!(run.provider, format!("plugin:{slug}"));
        assert_eq!(run.provider_instance_id, instance.id.to_string());
        assert_eq!(run.direction.as_deref(), Some("bidirectional"));
        assert_eq!(run.status, "partial");
        assert_eq!(
            run.started_at,
            Some(
                DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")
                    .unwrap()
                    .with_timezone(&Utc)
            )
        );
        assert_eq!(
            run.finished_at,
            Some(
                DateTime::parse_from_rfc3339("2026-01-02T02:05:06Z")
                    .unwrap()
                    .with_timezone(&Utc)
            )
        );
        assert_eq!(run.counts["pulled"], json!(2));
        assert_eq!(run.counts["pushed"], json!(1));
        assert_eq!(run.counts["skipped"], json!(0));
        assert_eq!(run.counts["errors"], json!(1));
        assert_eq!(run.error.as_deref().map(str::len), Some(500));

        // Unknown status maps to error, absent counts to zero.
        f.service
            .host_report_sync_run(
                &ctx,
                json!({
                    "started-at": "2026-01-02T03:04:05Z",
                    "finished-at": "2026-01-02T03:04:06Z",
                    "status": "bogus",
                }),
            )
            .await
            .unwrap();
        let runs = servers
            .list_sync_runs(&mydia_media_servers::SyncRunFilter {
                provider: Some(format!("plugin:{slug}")),
                ..mydia_media_servers::SyncRunFilter::default()
            })
            .await
            .unwrap();
        assert_eq!(runs.len(), 2);
        let newest = runs
            .iter()
            .find(|run| run.status == "error")
            .expect("error status run");
        assert_eq!(newest.counts["pulled"], json!(0));
        assert!(newest.error.is_none());

        // Malformed timestamps fail as invalid-request before writing.
        let err = f
            .service
            .host_report_sync_run(
                &ctx,
                json!({
                    "started-at": "not-a-time",
                    "finished-at": "2026-01-02T03:04:06Z",
                    "status": "ok",
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind, PluginErrorType::InvalidRequest);
        assert_eq!(err.message, "started-at must be an RFC3339 timestamp");

        // A missing instance is a not-found invocation error.
        let no_instance = HostContext::new(slug, None, Handler::OnSchedule, "inv-sync");
        let err = f
            .service
            .host_report_sync_run(
                &no_instance,
                json!({
                    "started-at": "2026-01-02T03:04:05Z",
                    "finished-at": "2026-01-02T03:04:06Z",
                    "status": "ok",
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind, PluginErrorType::NotFound);
        assert_eq!(err.message, "no plugin instance for this invocation");
    }
}

fn media_file_imported() -> Value {
    json!({
        "event": {
            "id": Uuid::new_v4().to_string(),
            "category": "media",
            "type": "media_file.imported",
            "actor_type": "job",
            "actor_id": "media_import",
            "resource_type": "media_item",
            "resource_id": Uuid::new_v4().to_string(),
            "severity": "info",
            "metadata": {
                "file_path": "Harbor.Lights.2021.1080p.x264.mkv",
                "resolution": "1080p",
                "codec": "x264",
                "size": 11,
                "media_title": "Harbor Lights",
                "media_type": "movie",
            },
            "inserted_at": "2026-01-01T00:00:00Z",
        }
    })
}

#[tokio::test]
async fn an_imported_file_reaches_the_bundled_plex_plugin() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        f.service.register_plugins().await;
        let instance = instances::create(
            f.db_conn(),
            "plex",
            instances::InstanceChanges {
                name: Some("Living room".to_owned()),
                ..instances::InstanceChanges::default()
            },
        )
        .await
        .unwrap();
        f.service.start_dispatcher();
        f.events.publish(RawEnvelope(media_file_imported()));
        // Plex is a durable plugin: its event waits in a delivery job.
        let mut queued = Vec::new();
        for _ in 0..200 {
            queued = delivery_jobs(f.db_conn()).await;
            if !queued.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        f.service.stop_dispatcher();
        assert_eq!(queued.len(), 1, "{backend:?}: {queued:?}");
        let args = &queued[0];
        assert_eq!(args["slug"], "plex");
        assert_eq!(args["instance_id"], instance.id.to_string());

        let outcome = f
            .service
            .deliver_notification(
                "plex",
                args["instance_id"].as_str(),
                args["payload"].clone(),
            )
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok, "{backend:?}");
        let state = f.runtime.state.lock().unwrap();
        assert_eq!(state.calls.len(), 1, "{backend:?}");
        let call = &state.calls[0];
        assert_eq!(call.slug, "plex");
        assert_eq!(call.instance_id, Some(instance.id));
        assert_eq!(call.payload["event"], "media_file.imported");
        assert_eq!(call.payload["metadata"]["media_title"], "Harbor Lights");
    }
}

/// The arguments of the queued `Notifier.Delivery` jobs.
async fn delivery_jobs(db: &Db) -> Vec<Value> {
    use sea_orm::ConnectionTrait as _;

    let rows = db
        .conn()
        .query_all_raw(sea_orm::Statement::from_string(
            db.conn().get_database_backend(),
            "SELECT CAST(args AS TEXT) AS args FROM oban_jobs \
             WHERE worker = 'Mydia.Plugins.Notifier.Delivery'",
        ))
        .await
        .unwrap();
    rows.iter()
        .map(|row| serde_json::from_str(&row.try_get::<String>("", "args").unwrap()).unwrap())
        .collect()
}

/// A plugin with a page and a shelf, whose page calls and fills stay in the
/// guest until the returned semaphore has permits.
async fn held_page_plugin(f: &Fixture, slug: &str) -> Arc<tokio::sync::Semaphore> {
    let mut manifest = shelf_manifest(slug);
    manifest["capabilities"]["surfaces:page"] = json!(true);
    manifest["page"] = json!({"title": "Test Page", "icon": "hero-film"});
    f.service
        .install_sideload(manifest, b"fake-wasm".to_vec(), true, None)
        .await
        .unwrap();
    let hold = Arc::new(tokio::sync::Semaphore::new(0));
    f.runtime.state.lock().unwrap().hold_pages = Some(hold.clone());
    hold
}

async fn call_as(
    service: &PluginsService,
    slug: &str,
    handler: Handler,
) -> Result<GuestCallResult, PluginError> {
    let opts = GuestCallOptions {
        acting_user_id: Some(Uuid::new_v4()),
        ..GuestCallOptions::default()
    };
    service.call_guest(slug, handler, json!({}), opts).await
}

#[tokio::test]
async fn pages_and_fills_leave_one_pool_worker_for_events() {
    let f = fixture(
        mydia_db::Backend::Sqlite,
        Some("plugins:\n  pool_size: 3\n"),
    )
    .await;
    let slug = "slots-plugin";
    let hold = held_page_plugin(&f, slug).await;
    let mut held = Vec::new();
    for handler in [Handler::OnHttp, Handler::FillShelf] {
        let service = f.service.clone();
        held.push(tokio::spawn(async move {
            call_as(&service, slug, handler).await
        }));
    }
    wait_for_calls(&f, 2).await;

    // Both slots of a pool of three are taken: other users' calls wait two
    // seconds and give up, while an event still runs.
    let began = std::time::Instant::now();
    let (page, fill, event) = tokio::join!(
        call_as(&f.service, slug, Handler::OnHttp),
        call_as(&f.service, slug, Handler::FillShelf),
        f.service.call_guest(
            slug,
            Handler::OnEvent,
            json!({"event": "media_item.added"}),
            GuestCallOptions::default()
        ),
    );
    assert_eq!(page.unwrap_err().kind, PluginErrorType::Busy);
    assert_eq!(fill.unwrap_err().kind, PluginErrorType::Busy);
    assert!(began.elapsed() >= std::time::Duration::from_secs(2));
    event.unwrap();

    // A slot that comes free while a call waits is taken.
    let service = f.service.clone();
    let waiting = tokio::spawn(async move { call_as(&service, slug, Handler::OnHttp).await });
    hold.add_permits(3);
    waiting.await.unwrap().unwrap();
    for call in held {
        call.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn a_pool_of_one_still_serves_a_page() {
    let f = fixture(
        mydia_db::Backend::Sqlite,
        Some("plugins:\n  pool_size: 1\n"),
    )
    .await;
    let slug = "one-slot-plugin";
    let hold = held_page_plugin(&f, slug).await;
    hold.add_permits(1);
    call_as(&f.service, slug, Handler::OnHttp).await.unwrap();
}

#[tokio::test]
async fn a_failed_delivery_is_logged_as_a_warning() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "delivery-plugin";
        f.service
            .install_sideload(
                basic_manifest(slug, json!({})),
                b"fake-wasm".to_vec(),
                true,
                None,
            )
            .await
            .unwrap();
        for delivered in [true, false] {
            f.runtime.push(GuestCallResult::Json(
                json!({"delivered": delivered, "status": if delivered { 204 } else { 502 }}),
            ));
            f.service
                .call_guest(
                    slug,
                    Handler::OnEvent,
                    json!({"event": "media_item.added"}),
                    GuestCallOptions::default(),
                )
                .await
                .unwrap();
        }
        let lines: Vec<(String, String)> = logs::recent(f.db_conn(), slug, None, None, 10)
            .await
            .unwrap()
            .into_iter()
            .filter_map(|log| Some((log.level, log.message?)))
            .filter(|(_, message)| !message.starts_with("invoke "))
            .collect();
        assert!(
            lines.iter().any(|(level, message)| level == "info"
                && message.starts_with("on-event ok")
                && message.ends_with("delivered=true status=204")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|(level, message)| level == "warn"
                && message.starts_with("on-event not delivered")
                && message.ends_with("status=502")),
            "{lines:?}"
        );
    }
}

#[tokio::test]
async fn bundled_plugins_resolve_embedded_artifacts() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        f.service.ensure_bundled().await.unwrap();
        for slug in ["plex", "simkl_sync", "webhook-notifier"] {
            let config = f.service.fetch_config(slug).await.unwrap();
            let bytes = f
                .service
                .resolve_artifact(&config)
                .unwrap_or_else(|error| panic!("{slug} artifact: {error}"));
            assert!(bytes.len() > 1000, "{slug} wasm should be non-trivial");
            assert_eq!(&bytes[0..4], b"\0asm", "{slug} wasm magic");
        }
        // The override dir still wins when set; an unknown plugin has none.
        assert!(
            f.service
                .resolve_artifact(&configs::ConfigRecord {
                    slug: "no-such-plugin".to_owned(),
                    ..f.service.fetch_config("plex").await.unwrap()
                })
                .is_err()
        );
    }
}

#[tokio::test]
async fn accounts_hook_resets_shelves_and_sweeps_plugin_data_on_user_delete() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "hook-shelf-plugin";
        f.service
            .install_sideload(shelf_manifest(slug), b"fake-wasm".to_vec(), true, None)
            .await
            .unwrap();
        let (user_id, _) = f.user(Role::User).await;
        let instance = instances::default_instance(f.db_conn(), slug)
            .await
            .unwrap()
            .unwrap();
        let link = mydia_plugins::account_links::upsert_user_flow_link(
            f.db_conn(),
            f.clock.as_ref(),
            instance.id,
            user_id,
            mydia_plugins::account_links::UserLinkAttrs {
                access_token: Some("token".to_owned()),
                status: Some("active".to_owned()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let link_key = format!("link/{}/token", link.id);
        let conn_key = format!("conn/{}/state", link.id);
        let settings = mydia_plugins::runtime_config::PluginSettings::default();
        kv::set(f.db_conn(), &settings, instance.id, &link_key, "v")
            .await
            .unwrap();
        kv::set(f.db_conn(), &settings, instance.id, &conn_key, "v")
            .await
            .unwrap();

        let shelf_id = f.service.shelves_for_user(user_id, "home").await.unwrap()[0]
            .shelf
            .id;
        f.runtime.push(GuestCallResult::Shelf(vec![
            json!({"item": {"media_type": "movie", "tmdb_id": 1}}),
        ]));
        f.service.fill_shelf(shelf_id).await.unwrap();

        let accounts = Accounts::new(f.db.db().clone(), f.clock.clone(), f.events.clone())
            .with_plugin_user_data(Arc::new(mydia_plugins::accounts_hooks::AccountsHooks::new(
                f.db.db().clone(),
                f.events.clone(),
            )));
        let mut shelf_events = f.events.subscribe::<mydia_plugins::events::ShelfUpdated>();
        accounts
            .set_restrictions(user_id, vec!["movie".to_owned()], Some(12))
            .await
            .unwrap();
        let updated = shelf_events
            .try_recv()
            .expect("reset publishes shelf_updated per shelf");
        assert_eq!(updated.user_id, user_id);
        assert_eq!(updated.shelf_id, shelf_id);
        let views = f.service.shelves_for_user(user_id, "home").await.unwrap();
        assert!(
            views.iter().all(|v| v.shelf.filled_at.is_none()
                && v.shelf.stale_at.is_none()
                && v.items.is_empty()),
            "restriction change should reset the user's shelves"
        );

        // Fill again, then delete the user: the link's reserved KV prefixes
        // are swept only after the delete succeeds.
        f.runtime.push(GuestCallResult::Shelf(vec![
            json!({"item": {"media_type": "movie", "tmdb_id": 2}}),
        ]));
        f.service.fill_shelf(shelf_id).await.unwrap();
        let (admin_id, _) = f.user(Role::Admin).await;
        let admin = mydia_core::auth::Principal::new(
            admin_id,
            Role::Admin,
            mydia_core::auth::Restrictions::default(),
            None,
            mydia_core::auth::AuthMethod::Session,
        );
        accounts.delete_user(&admin, user_id).await.unwrap();
        assert_eq!(
            kv::get(f.db_conn(), instance.id, &link_key).await.unwrap(),
            None
        );
        assert_eq!(
            kv::get(f.db_conn(), instance.id, &conn_key).await.unwrap(),
            None
        );
    }
}

#[tokio::test]
async fn instance_health_checks_cache_normalize_and_schedule() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "health-plugin";
        f.service
            .install_sideload(
                basic_manifest(slug, json!({"setup": true})),
                b"fake-wasm".to_vec(),
                true,
                None,
            )
            .await
            .unwrap();
        let instance = instances::default_instance(f.db_conn(), slug)
            .await
            .unwrap()
            .unwrap();
        let map = f
            .service
            .instance_health_status_map(std::slice::from_ref(&instance));
        assert_eq!(map[&instance.id].status, "unknown");
        assert_eq!(map[&instance.id].checked_at, None);

        f.runtime.push(GuestCallResult::Health(json!({
            "status": "ok",
            "message": null,
            "action": null,
        })));
        let result = f
            .service
            .check_instance_health(instance.id, false)
            .await
            .unwrap();
        assert_eq!(result.status, "ok");
        assert_eq!(result.message, None);
        assert_eq!(result.checked_at, Some(f.clock.now()));
        assert_eq!(f.runtime.state.lock().unwrap().calls.len(), 1);
        assert_eq!(
            f.runtime.state.lock().unwrap().calls[0].handler,
            Handler::CheckHealth
        );
        let map = f
            .service
            .instance_health_status_map(std::slice::from_ref(&instance));
        assert_eq!(map[&instance.id].status, "ok");

        // Within the 10-minute cache TTL the cached result answers.
        f.clock.advance(chrono::TimeDelta::minutes(5));
        let cached = f
            .service
            .check_instance_health(instance.id, false)
            .await
            .unwrap();
        assert_eq!(cached.status, "ok");
        assert_eq!(f.runtime.state.lock().unwrap().calls.len(), 1);

        // `force` bypasses the cache and normalizes the guest's health.
        f.runtime.push(GuestCallResult::Health(json!({
            "status": "degraded",
            "message": "token expired",
            "action": "reconnect",
        })));
        let forced = f
            .service
            .check_instance_health(instance.id, true)
            .await
            .unwrap();
        assert_eq!(forced.status, "degraded");
        assert_eq!(forced.message.as_deref(), Some("token expired"));
        assert_eq!(forced.action.as_deref(), Some("reconnect"));
        assert_eq!(f.runtime.state.lock().unwrap().calls.len(), 2);

        // Once stale, the next check calls the guest again.
        f.clock.advance(chrono::TimeDelta::minutes(11));
        f.runtime.push(GuestCallResult::Health(json!({
            "status": "unauthorized",
            "message": null,
            "action": null,
        })));
        let fresh = f
            .service
            .check_instance_health(instance.id, false)
            .await
            .unwrap();
        assert_eq!(fresh.status, "unauthorized");
        assert_eq!(f.runtime.state.lock().unwrap().calls.len(), 3);

        // A pre-1.5 contract (or one without the typed exports) reports
        // unsupported without calling the guest.
        let unsupported_slug = "health-unsupported";
        f.service
            .install_sideload(
                basic_manifest(unsupported_slug, json!({})),
                b"fake-wasm".to_vec(),
                true,
                None,
            )
            .await
            .unwrap();
        let unsupported_instance = instances::default_instance(f.db_conn(), unsupported_slug)
            .await
            .unwrap()
            .unwrap();
        let calls_before = f.runtime.state.lock().unwrap().calls.len();
        let result = f
            .service
            .check_instance_health(unsupported_instance.id, false)
            .await
            .unwrap();
        assert_eq!(result.status, "unsupported");
        assert_eq!(result.checked_at, None);
        assert_eq!(f.runtime.state.lock().unwrap().calls.len(), calls_before);

        // A disabled instance reports disabled without caching or calling.
        let disabled = instances::update(
            f.db_conn(),
            &unsupported_instance,
            instances::InstanceChanges {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let result = f
            .service
            .check_instance_health(disabled.id, true)
            .await
            .unwrap();
        assert_eq!(result.status, "disabled");
        let map = f
            .service
            .instance_health_status_map(std::slice::from_ref(&disabled));
        assert_eq!(map[&disabled.id].status, "disabled");
        assert_eq!(f.runtime.state.lock().unwrap().calls.len(), calls_before);

        // A plugin that is not running (or lacks a plugin) is unreachable,
        // with the error message cached.
        f.service.deactivate(unsupported_slug).await;
        let stopped = instances::update(
            f.db_conn(),
            &disabled,
            instances::InstanceChanges {
                enabled: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let result = f
            .service
            .check_instance_health(stopped.id, true)
            .await
            .unwrap();
        assert_eq!(result.status, "unreachable");
        assert!(result.message.is_some());
        assert_eq!(result.checked_at, Some(f.clock.now()));

        // The scheduler performs the immediate boot check for enabled
        // instances and stops cleanly.
        let scheduled_slug = "health-scheduled";
        f.service
            .install_sideload(
                basic_manifest(scheduled_slug, json!({"setup": true})),
                b"fake-wasm".to_vec(),
                true,
                None,
            )
            .await
            .unwrap();
        let scheduled_instance = instances::default_instance(f.db_conn(), scheduled_slug)
            .await
            .unwrap()
            .unwrap();
        // Only the scheduled plugin's instance is enabled, so the shared
        // fake guest queue always answers its check.
        for record in [&instance, &stopped] {
            instances::update(
                f.db_conn(),
                record,
                instances::InstanceChanges {
                    enabled: Some(false),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        }
        f.runtime.push(GuestCallResult::Health(json!({
            "status": "ok",
            "message": null,
            "action": null,
        })));
        let service = Arc::new(f.service.clone());
        service.spawn_instance_health_scheduler();
        for _ in 0..200 {
            let map = service.instance_health_status_map(std::slice::from_ref(&scheduled_instance));
            if map[&scheduled_instance.id].status == "ok" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let map = service.instance_health_status_map(std::slice::from_ref(&scheduled_instance));
        assert_eq!(map[&scheduled_instance.id].status, "ok");
        service.stop_instance_health_scheduler();
    }
}

#[tokio::test]
async fn account_links_and_connections_store_encrypted_credentials() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "connections-plugin";
        let manifest = basic_manifest(
            slug,
            json!({
                "capabilities": {
                    "events:subscribe": ["media_item.added"],
                    "users:connections": true,
                    "net:http": ["api.example.com"]
                },
                "connection": {
                    "type": "oauth_device",
                    "code_url": "https://api.example.com/device/code",
                    "poll_url": "https://api.example.com/device/token",
                    "verification_url": "https://api.example.com/activate"
                }
            }),
        );
        f.service
            .install_sideload(manifest, b"fake-wasm".to_vec(), true, None)
            .await
            .unwrap();
        let (user_id, _principal) = f.user(Role::User).await;
        let instance = instances::default_instance(f.db_conn(), slug)
            .await
            .unwrap()
            .unwrap();
        let link = mydia_plugins::account_links::upsert_user_flow_link(
            f.db_conn(),
            f.clock.as_ref(),
            instance.id,
            user_id,
            mydia_plugins::account_links::UserLinkAttrs {
                access_token: Some("secret-token".to_owned()),
                external_user_id: Some("remote-1".to_owned()),
                external_username: Some("alice".to_owned()),
                meta: Some(json!({})),
                status: Some("active".to_owned()),
                source: Some("device_flow".to_owned()),
            },
        )
        .await
        .unwrap();
        assert!(link.access_token.is_some());
        let debug = format!("{link:?}");
        assert!(!debug.contains("secret-token"), "Debug must redact tokens");
        let listed = mydia_plugins::account_links::list(f.db_conn(), instance.id)
            .await
            .unwrap();
        assert_eq!(listed.len(), 1);
        // Unique (instance, role=user, user_id) replaces rather than duplicates.
        mydia_plugins::account_links::upsert_user_flow_link(
            f.db_conn(),
            f.clock.as_ref(),
            instance.id,
            user_id,
            mydia_plugins::account_links::UserLinkAttrs {
                access_token: Some("rotated".to_owned()),
                external_user_id: Some("remote-1".to_owned()),
                external_username: Some("alice".to_owned()),
                meta: Some(json!({})),
                status: Some("active".to_owned()),
                source: Some("device_flow".to_owned()),
            },
        )
        .await
        .unwrap();
        let listed = mydia_plugins::account_links::list(f.db_conn(), instance.id)
            .await
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].access_token.as_deref(), Some("rotated"));
        // Deleting the link sweeps link/<id>/ and conn/<id>/ prefixes.
        let settings = mydia_plugins::service::plugin_settings(&f.config);
        kv::set_many(
            f.db_conn(),
            &settings,
            instance.id,
            vec![
                (format!("link/{}/cursor", link.id), "c".to_owned()),
                (format!("conn/{}/state", link.id), "s".to_owned()),
                ("other".to_owned(), "o".to_owned()),
            ],
        )
        .await
        .unwrap();
        mydia_plugins::account_links::delete(f.db_conn(), &link)
            .await
            .unwrap();
        let remaining = kv::list(f.db_conn(), instance.id, "", None).await.unwrap();
        assert_eq!(
            remaining
                .entries
                .iter()
                .map(|(k, _)| k.as_str())
                .collect::<Vec<_>>(),
            vec!["other"]
        );
    }
}

#[tokio::test]
async fn settings_declared_for_a_renamed_plugin_never_reach_another_one() {
    for backend in backends() {
        let settings = json!({"url": "https://declared.example.net"}).to_string();
        let f = fixture_env(
            backend,
            None,
            &[
                ("PLUGIN_0_SLUG", "assistant-openai"),
                ("PLUGIN_0_SETTINGS", settings.as_str()),
            ],
        )
        .await;
        let manifest = basic_manifest(
            "assistant",
            json!({
                "capabilities": {
                    "events:subscribe": ["media_item.added"],
                    "net:http": ["api.example.com"]
                },
                "settings_schema": [
                    {"key": "url", "type": "url", "label": "URL", "grants_host": true}
                ]
            }),
        );
        let declared = json!("https://declared.example.net");

        // The renamed plugin still gets settings declared for its old slug.
        f.service
            .install_sideload(manifest.clone(), b"fake-wasm".to_vec(), false, None)
            .await
            .unwrap();
        let renamed = f.service.fetch_config("assistant").await.unwrap();
        assert_eq!(renamed.settings.get("url"), Some(&declared));

        // Left under the old slug, it keeps them, and its identity, when
        // another plugin is installed as `assistant`.
        execute_all(
            f.db.db(),
            &["UPDATE plugin_configs SET slug = 'assistant-openai' WHERE slug = 'assistant'"],
        )
        .await;
        f.service
            .install_sideload(manifest, b"fake-wasm".to_vec(), false, None)
            .await
            .unwrap();
        f.service.sync_declarations().await.unwrap();
        let other = f.service.fetch_config("assistant").await.unwrap();
        assert_eq!(other.settings.get("url"), None);
        assert!(f.service.declared_setting_keys(&other).await.is_empty());
        let kept = f.service.fetch_config("assistant-openai").await.unwrap();
        assert_eq!(kept.settings.get("url"), Some(&declared));
        assert_eq!(
            f.service.descriptor_from_config(&kept).unwrap().slug,
            "assistant-openai"
        );
    }
}

#[tokio::test]
async fn declared_settings_instances_and_sources_sync_from_yaml_and_env() {
    for backend in backends() {
        let public_key = "untrusted comment: minisign public key 6880DD5308CBEC43
RWRD7MsIU92AaCPJPKONRryN3kDOt48iiyU9vHJblaxnE5ZnpCS2qNl+";
        let yaml = r"plugin_settings:
  - slug: cfgplugin
    settings:
      url: https://yaml.example.net/api
plugin_sources:
  - url: https://yaml-catalog.example/index.json
    public_key: |
      untrusted comment: minisign public key 6880DD5308CBEC43
      RWRD7MsIU92AaCPJPKONRryN3kDOt48iiyU9vHJblaxnE5ZnpCS2qNl+
plugin_instances:
  - plugin: cfgplugin
    name: YAML Instance
    enabled: true
    settings:
      url: https://inst.example.net
";
        let env_settings = json!({"url": "https://env.example.net/api"}).to_string();
        let f = fixture_env(
            backend,
            Some(yaml),
            &[
                ("PLUGIN_1_SLUG", "cfgplugin"),
                ("PLUGIN_1_SETTINGS", env_settings.as_str()),
                (
                    "PLUGINS_SOURCE_0_URL",
                    "https://env-catalog.example/index.json",
                ),
                ("PLUGINS_SOURCE_0_PUBLIC_KEY", public_key),
                ("PLUGIN_CFGPLUGIN_0_NAME", "Env Instance"),
                ("PLUGIN_CFGPLUGIN_0_URL", "https://envinst.example.net"),
            ],
        )
        .await;
        let manifest = basic_manifest(
            "cfgplugin",
            json!({
                "capabilities": {
                    "events:subscribe": ["media_item.added"],
                    "net:http": ["api.example.com"]
                },
                "settings_schema": [
                    {"key": "url", "type": "url", "label": "URL", "grants_host": true}
                ]
            }),
        );
        f.service
            .install_sideload(manifest, b"fake-wasm".to_vec(), false, None)
            .await
            .unwrap();
        f.service.sync_declarations().await.unwrap();

        // Env wins over YAML for the declared setting. Declaring a setting
        // never approves or grants the plugin, so the host grant appears only
        // once approved, derived from the effective URL.
        let config = f.service.fetch_config("cfgplugin").await.unwrap();
        assert_eq!(
            config.settings.get("url"),
            Some(&json!("https://env.example.net/api"))
        );
        assert!(config.granted_capabilities.is_empty());
        let keys = f.service.declared_setting_keys(&config).await;
        assert_eq!(keys, vec!["url".to_owned()]);
        f.service.approve("cfgplugin").await.unwrap();
        let config = f.service.fetch_config("cfgplugin").await.unwrap();
        assert_eq!(
            config.granted_capabilities.get("net:http"),
            Some(&json!(["api.example.com", "env.example.net"]))
        );

        // Both declared catalogs were persisted as declared rows.
        let sources = f.service.list_sources().await.unwrap();
        let urls: HashSet<&str> = sources.iter().map(|s| s.url.as_str()).collect();
        assert!(urls.contains("https://yaml-catalog.example/index.json"));
        assert!(urls.contains("https://env-catalog.example/index.json"));
        assert!(sources.iter().all(|s| s.declared));

        // Both declared instances were persisted with runtime keys.
        let instances = instances::list(f.db_conn(), "cfgplugin").await.unwrap();
        let names: HashSet<&str> = instances.iter().map(|i| i.name.as_str()).collect();
        assert!(names.contains("YAML Instance"));
        assert!(names.contains("Env Instance"));
        let env_instance = instances.iter().find(|i| i.name == "Env Instance").unwrap();
        assert_eq!(env_instance.runtime_key.as_deref(), Some("Env Instance"));
        assert_eq!(
            env_instance.settings.get("url"),
            Some(&json!("https://envinst.example.net"))
        );
    }
}

#[tokio::test]
async fn index_entries_browse_detects_update_only_from_same_origin() {
    let entries = vec![mydia_plugins::index::Entry {
        slug: "p".to_owned(),
        name: "P".to_owned(),
        version: "2.0.0".to_owned(),
        description: None,
        author: None,
        package_url: "https://plugins.example.com/p.wasm".to_owned(),
        integrity: "sha256:abc".to_owned(),
        manifest: mydia_plugins::manifest::Manifest::parse(&basic_manifest("p", json!({})))
            .unwrap(),
        source_url: None,
        source_id: None,
        source_name: None,
    }];
    let f = fixture(mydia_db::Backend::Sqlite, None).await;
    let slug = "p";
    f.service
        .install_sideload(
            basic_manifest(slug, json!({})),
            b"fake-wasm".to_vec(),
            false,
            Some("https://plugins.example.com/p.wasm".to_owned()),
        )
        .await
        .unwrap();
    let configs = configs::list_db_configs(f.db_conn()).await.unwrap();
    assert_eq!(configs.len(), 1);
    // The installed config's origin is unknown (sideload URL host matches the
    // official index host only when it is the official host), so a catalog
    // without a source never claims an update for it.
    let updates = mydia_plugins::service::detect_updates(
        &configs,
        &entries,
        "https://plugins.mydia.dev/index.json",
    );
    assert!(updates.is_empty());
}

#[derive(Clone, Default)]
struct WarningCapture {
    messages: Arc<Mutex<Vec<String>>>,
}

impl tracing::Subscriber for WarningCapture {
    fn enabled(&self, _meta: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        struct Capture(Arc<Mutex<Vec<String>>>);
        impl tracing::field::Visit for Capture {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                self.0
                    .lock()
                    .unwrap()
                    .push(format!("{}={value:?}", field.name()));
            }
        }
        let mut capture = Capture(self.messages.clone());
        event.record(&mut capture);
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}

    fn clone_span(&self, id: &tracing::span::Id) -> tracing::span::Id {
        id.clone()
    }

    fn try_close(&self, _id: tracing::span::Id) -> bool {
        true
    }
}

fn capture_warnings<T>(f: impl FnOnce() -> T) -> (T, Vec<String>) {
    let capture = WarningCapture::default();
    let sink = capture.messages.clone();
    let result = tracing::subscriber::with_default(capture, f);
    let messages = sink.lock().unwrap().clone();
    (result, messages)
}

#[tokio::test]
async fn legacy_plex_media_servers_translate_to_plex_plugin_instances() {
    let yaml = r"media_servers:
  - name: Legacy YAML Plex
    type: plex
    url: http://10.0.0.4:32400
    token: yaml-token
  - name: Legacy Disabled Plex
    type: plex
    url: http://10.0.0.5:32400
    enabled: false
  - name: Jellyfin YAML
    type: jellyfin
    url: http://10.0.0.6:8096
plugin_instances:
  - plugin: plex
    name: Explicit Plex
    settings:
      url: http://10.0.0.7:32400
";
    let env = [
        ("MEDIA_SERVER_0_NAME", "Legacy YAML Plex"),
        ("MEDIA_SERVER_0_TYPE", "plex"),
        ("MEDIA_SERVER_0_URL", "http://10.0.0.9:32400"),
        ("MEDIA_SERVER_0_TOKEN", "duplicate-token"),
        ("MEDIA_SERVER_1_NAME", "Legacy Env Plex"),
        ("MEDIA_SERVER_1_TYPE", "plex"),
        ("MEDIA_SERVER_1_ENABLED", "false"),
        ("MEDIA_SERVER_1_URL", "http://10.0.0.8:32400"),
        ("MEDIA_SERVER_1_TOKEN", "env-token"),
        ("MEDIA_SERVER_2_NAME", "Env Jellyfin"),
        ("MEDIA_SERVER_2_TYPE", "jellyfin"),
        ("MEDIA_SERVER_2_URL", "http://10.0.0.10:8096"),
    ];
    for (index, backend) in backends().into_iter().enumerate() {
        let f = fixture_env(backend, Some(yaml), &env).await;
        let declarations = if index == 0 {
            let (first, first_logs) = capture_warnings(|| {
                mydia_plugins::runtime_config::load_declared(&f.config.current()).unwrap()
            });
            let (second, second_logs) = capture_warnings(|| {
                mydia_plugins::runtime_config::load_declared(&f.config.current()).unwrap()
            });
            assert!(
                first_logs
                    .iter()
                    .any(|line| line.contains("PLUGIN_PLEX_<N>_URL")
                        && line.contains("Legacy YAML Plex")),
                "{first_logs:?}"
            );
            assert!(
                second_logs
                    .iter()
                    .all(|line| !line.contains("PLUGIN_PLEX_<N>_URL")),
                "{second_logs:?}"
            );
            assert_eq!(first.plugin_instances, second.plugin_instances);
            second
        } else {
            mydia_plugins::runtime_config::load_declared(&f.config.current()).unwrap()
        };
        let decls = &declarations.plugin_instances;
        assert_eq!(decls.len(), 5, "{decls:?}");
        let explicit = decls.iter().find(|d| d.name == "Explicit Plex").unwrap();
        assert_eq!(explicit.plugin, "plex");
        assert_eq!(explicit.legacy_source, None);
        let legacy_yaml = decls
            .iter()
            .find(|d| {
                d.name == "Legacy YAML Plex"
                    && d.settings.get("url") == Some(&json!("http://10.0.0.4:32400"))
            })
            .unwrap();
        assert_eq!(legacy_yaml.plugin, "plex");
        assert_eq!(legacy_yaml.legacy_source.as_deref(), Some("media_servers"));
        assert!(legacy_yaml.enabled);
        assert_eq!(
            legacy_yaml.settings.get("token"),
            Some(&json!("yaml-token"))
        );
        let duplicate = decls
            .iter()
            .find(|d| {
                d.name == "Legacy YAML Plex"
                    && d.settings.get("url") == Some(&json!("http://10.0.0.9:32400"))
            })
            .unwrap();
        assert_eq!(duplicate.legacy_source.as_deref(), Some("media_servers"));
        let disabled = decls
            .iter()
            .find(|d| d.name == "Legacy Disabled Plex")
            .unwrap();
        assert!(!disabled.enabled);
        assert_eq!(
            disabled.settings.get("url"),
            Some(&json!("http://10.0.0.5:32400"))
        );
        assert_eq!(disabled.settings.get("token"), None);
        let env_plex = decls.iter().find(|d| d.name == "Legacy Env Plex").unwrap();
        assert!(!env_plex.enabled);
        assert_eq!(env_plex.legacy_source.as_deref(), Some("media_servers"));
        assert_eq!(
            env_plex.settings.get("url"),
            Some(&json!("http://10.0.0.8:32400"))
        );
        assert_eq!(env_plex.settings.get("token"), Some(&json!("env-token")));
        assert!(
            decls
                .iter()
                .all(|d| d.name != "Jellyfin YAML" && d.name != "Env Jellyfin")
        );

        // Non-plex declarations remain media servers and are not translated.
        let media_servers =
            mydia_media_servers::settings::runtime_servers(&f.config.current()).unwrap();
        let media_names: Vec<&str> = media_servers.iter().map(|s| s.name.as_str()).collect();
        assert!(media_names.contains(&"Jellyfin YAML"), "{media_names:?}");
        assert!(media_names.contains(&"Env Jellyfin"), "{media_names:?}");
        assert!(media_names.iter().all(|name| !name.contains("Plex")));
        assert!(media_servers.iter().all(|s| s.server_type == "jellyfin"));

        // Only translated entries are legacy declarations.
        let legacy = f.service.legacy_declarations();
        assert_eq!(legacy.len(), 4);
        assert!(
            legacy
                .iter()
                .all(|d| d.plugin == "plex" && d.legacy_source.as_deref() == Some("media_servers"))
        );
        assert!(legacy.iter().all(|d| d.name != "Explicit Plex"));

        // Translated declarations sync like declared instances, deduping the
        // repeated (plex, name) declaration with the first one winning.
        f.service.sync_declarations().await.unwrap();
        let rows = instances::list(f.db_conn(), "plex").await.unwrap();
        let names: HashSet<&str> = rows.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(
            names,
            HashSet::from([
                "Explicit Plex",
                "Legacy YAML Plex",
                "Legacy Disabled Plex",
                "Legacy Env Plex",
            ])
        );
        let yaml_row = rows.iter().find(|i| i.name == "Legacy YAML Plex").unwrap();
        assert_eq!(yaml_row.runtime_key.as_deref(), Some("Legacy YAML Plex"));
        assert!(yaml_row.enabled);
        assert_eq!(
            yaml_row.settings.get("url"),
            Some(&json!("http://10.0.0.4:32400")),
            "the first declaration wins over the duplicate env entry"
        );
        assert_eq!(yaml_row.settings.get("token"), None);
        assert_eq!(
            yaml_row.approved_endpoints,
            vec![mydia_plugins::net_gate::Endpoint {
                scheme: "http".into(),
                host: "10.0.0.4".into(),
                port: 32400,
            }]
        );
        let credential =
            mydia_plugins::account_links::credential(f.db_conn(), yaml_row.id, "owner")
                .await
                .unwrap()
                .unwrap();
        assert_eq!(credential.access_token.as_deref(), Some("yaml-token"));
        let disabled_row = rows
            .iter()
            .find(|i| i.name == "Legacy Disabled Plex")
            .unwrap();
        assert!(!disabled_row.enabled);
        let env_row = rows.iter().find(|i| i.name == "Legacy Env Plex").unwrap();
        assert_eq!(env_row.runtime_key.as_deref(), Some("Legacy Env Plex"));
        assert!(!env_row.enabled);
        let env_credential =
            mydia_plugins::account_links::credential(f.db_conn(), env_row.id, "owner")
                .await
                .unwrap()
                .unwrap();
        assert_eq!(env_credential.access_token.as_deref(), Some("env-token"));
        let explicit_row = rows.iter().find(|i| i.name == "Explicit Plex").unwrap();
        assert_eq!(explicit_row.runtime_key.as_deref(), Some("Explicit Plex"));
        let ids_before: HashSet<Uuid> = rows.iter().map(|i| i.id).collect();

        // Repeating the sync does not duplicate rows or change their ids.
        f.service.sync_declarations().await.unwrap();
        let again = instances::list(f.db_conn(), "plex").await.unwrap();
        assert_eq!(again.len(), 4);
        let ids_after: HashSet<Uuid> = again.iter().map(|i| i.id).collect();
        assert_eq!(ids_before, ids_after);
    }
}

#[tokio::test]
async fn embedded_bundled_plugins_seed_enabled_and_keep_admin_choices() {
    // No `MYDIA_BUNDLED_PLUGINS_DIR` and no `priv/plugins` beside the crate:
    // the manifests compiled into the binary are what seeds.
    for backend in backends() {
        let f = fixture(backend, None).await;
        f.service.ensure_bundled().await.unwrap();

        let mut slugs: Vec<String> = f
            .service
            .list_configs()
            .await
            .unwrap()
            .into_iter()
            .map(|c| c.slug)
            .collect();
        slugs.sort();
        assert_eq!(slugs, ["plex", "simkl_sync", "webhook-notifier"]);

        let simkl = f.service.fetch_config("simkl_sync").await.unwrap();
        assert_eq!(simkl.source_url.as_deref(), Some("bundled"));
        assert!(simkl.enabled);
        assert_eq!(simkl.name, "Simkl Sync");
        assert_eq!(simkl.version.as_deref(), Some("1.1.0"));
        assert!(simkl.wasm_module.is_none());
        assert_eq!(
            simkl.granted_capabilities.get("net:http"),
            Some(&json!(["api.simkl.com", "simkl.com"]))
        );

        // The Integrations page lists the device-flow plugin.
        let connectable = mydia_plugins::connections::list_connectable(f.db_conn())
            .await
            .unwrap();
        assert_eq!(connectable.len(), 1);
        assert_eq!(connectable[0].slug, "simkl_sync");
        assert_eq!(connectable[0].name, "Simkl Sync");

        // A second pass is idempotent and never re-enables a disabled plugin.
        f.service.set_enabled("simkl_sync", false).await.unwrap();
        f.service.ensure_bundled().await.unwrap();
        assert_eq!(f.service.list_configs().await.unwrap().len(), 3);
        assert!(!f.service.fetch_config("simkl_sync").await.unwrap().enabled);
    }
}

/// A server updated from a release whose bundled manifests had no summary.
#[tokio::test]
async fn bundled_plugin_gets_its_new_manifest_at_boot() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        f.service.ensure_bundled().await.unwrap();
        let config = f.service.fetch_config("webhook-notifier").await.unwrap();
        let mut old = config.manifest.clone().unwrap();
        old.as_object_mut().unwrap().remove("summary");
        old.as_object_mut().unwrap().remove("icon");
        let changes = mydia_plugins::configs::ConfigChanges {
            manifest: Some(Some(old)),
            ..Default::default()
        };
        mydia_plugins::configs::update_config(f.db.db(), &config, &changes)
            .await
            .unwrap();

        f.service.ensure_bundled().await.unwrap();
        let manifest = f
            .service
            .fetch_config("webhook-notifier")
            .await
            .unwrap()
            .manifest
            .unwrap();
        assert_eq!(
            manifest["summary"],
            "Get notified in Discord, ntfy or any webhook."
        );
        assert_eq!(manifest["icon"], "hero-bell");
    }
}

#[tokio::test]
async fn data_list_namespaces_paginate_serialize_and_watch_history() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "data-list-plugin";
        let manifest = basic_manifest(
            slug,
            json!({
                "capabilities": {
                    "events:subscribe": ["media_item.added"],
                    "surfaces:page": true,
                    "data:read": [
                        "media_item",
                        "library_item",
                        "playback_progress",
                        "watch_history"
                    ]
                },
                "page": {"title": "Data List", "icon": "hero-film"}
            }),
        );
        f.service
            .install_sideload(manifest, b"fake-wasm".to_vec(), true, None)
            .await
            .unwrap();
        let (user_id, _principal) = f.user(Role::User).await;
        let at = |offset: i64| DateTime::<Utc>::from_timestamp(1_800_000_000 + offset, 0).unwrap();
        let ids: Vec<Uuid> = (1..=3).map(|_| Uuid::new_v4()).collect();
        {
            let mut state = f.hooks.state.lock().unwrap();
            for (index, id) in ids.iter().enumerate() {
                let updated_at = at(index as i64 + 1);
                let title = ["First", "Second", "Third"][index];
                state.media_page.push((
                    MediaItemProjection {
                        id: *id,
                        item_type: "movie".to_owned(),
                        title: title.to_owned(),
                        year: Some(2026),
                        tmdb_id: Some(index as i32 + 1),
                        genres: vec!["Action".to_owned()],
                        ..MediaItemProjection::default()
                    },
                    PageCursor {
                        updated_at,
                        id: *id,
                    },
                ));
                state.library_page.push((
                    LibraryItemProjection {
                        id: *id,
                        item_type: "movie".to_owned(),
                        title: title.to_owned(),
                        year: Some(2026),
                        tmdb_id: Some(index as i32 + 1),
                        tvdb_id: None,
                        imdb_id: None,
                        owned: index == 0,
                        updated_at,
                    },
                    PageCursor {
                        updated_at,
                        id: *id,
                    },
                ));
                state.progress_page.push((
                    PlaybackProgressRow {
                        user_id,
                        item_type: "movie".to_owned(),
                        media_item_id: Some(*id),
                        episode_id: None,
                        tmdb_id: Some(index as i32 + 1),
                        tvdb_id: None,
                        imdb_id: None,
                        season_number: None,
                        episode_number: None,
                        watched: index == 0,
                        position_seconds: Some(10 * (index as i32 + 1)),
                        duration_seconds: Some(100),
                        last_watched_at: Some(updated_at),
                        updated_at,
                        origin: Some("plex".to_owned()),
                    },
                    PageCursor {
                        updated_at,
                        id: *id,
                    },
                ));
            }
            state.watch_rows = vec![
                PlaybackProgressRow {
                    user_id,
                    item_type: "movie".to_owned(),
                    media_item_id: Some(ids[1]),
                    episode_id: None,
                    tmdb_id: Some(2),
                    tvdb_id: None,
                    imdb_id: None,
                    season_number: None,
                    episode_number: None,
                    watched: false,
                    position_seconds: Some(30),
                    duration_seconds: Some(100),
                    last_watched_at: Some(at(20)),
                    updated_at: at(20),
                    origin: Some("plex".to_owned()),
                },
                PlaybackProgressRow {
                    user_id,
                    item_type: "movie".to_owned(),
                    media_item_id: Some(ids[0]),
                    episode_id: None,
                    tmdb_id: Some(1),
                    tvdb_id: None,
                    imdb_id: None,
                    season_number: None,
                    episode_number: None,
                    watched: true,
                    position_seconds: Some(10),
                    duration_seconds: Some(100),
                    last_watched_at: Some(at(10)),
                    updated_at: at(10),
                    origin: Some("plex".to_owned()),
                },
            ];
        }
        let ctx = HostContext::new(slug, None, Handler::OnHttp, "inv-list").with_user(
            user_id,
            "user",
            "sess-list",
        );

        // media_item: two rows and a cursor, then the rest.
        let page = f
            .service
            .host_data_list(&ctx, json!({"namespace": "media_item", "limit": 2}), false)
            .await
            .unwrap();
        let items = page["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["media-item"]["title"], json!("First"));
        assert_eq!(items[1]["media-item"]["tmdb-id"], json!(2));
        let cursor = page["next-cursor"].as_str().unwrap().to_owned();
        let rest = f
            .service
            .host_data_list(
                &ctx,
                json!({"namespace": "media_item", "limit": 2, "cursor": cursor}),
                false,
            )
            .await
            .unwrap();
        let rest_items = rest["items"].as_array().unwrap();
        assert_eq!(rest_items.len(), 1);
        assert_eq!(rest_items[0]["media-item"]["title"], json!("Third"));
        assert!(rest["next-cursor"].is_null());
        // updated-since keeps rows at or after it.
        let since = f
            .service
            .host_data_list(
                &ctx,
                json!({"namespace": "media_item", "updated-since": at(2).to_rfc3339()}),
                false,
            )
            .await
            .unwrap();
        let since_items = since["items"].as_array().unwrap();
        assert_eq!(since_items.len(), 2);
        assert_eq!(since_items[0]["media-item"]["title"], json!("Second"));

        // library_item: ownership flag and its own cursor.
        let library = f
            .service
            .host_data_list(
                &ctx,
                json!({"namespace": "library_item", "limit": 1}),
                false,
            )
            .await
            .unwrap();
        let library_items = library["items"].as_array().unwrap();
        assert_eq!(library_items.len(), 1);
        assert_eq!(library_items[0]["library-item"]["owned"], json!(true));
        let cursor = library["next-cursor"].as_str().unwrap().to_owned();
        let library_rest = f
            .service
            .host_data_list(
                &ctx,
                json!({"namespace": "library_item", "limit": 5, "cursor": cursor}),
                false,
            )
            .await
            .unwrap();
        assert_eq!(library_rest["items"].as_array().unwrap().len(), 2);
        assert_eq!(
            library_rest["items"][0]["library-item"]["owned"],
            json!(false)
        );

        // playback_progress: keyset page, origin included when asked.
        let progress = f
            .service
            .host_data_list(
                &ctx,
                json!({"namespace": "playback_progress", "limit": 2}),
                true,
            )
            .await
            .unwrap();
        let progress_items = progress["items"].as_array().unwrap();
        assert_eq!(progress_items.len(), 2);
        assert_eq!(
            progress_items[0]["playback-progress"]["position-seconds"],
            json!(10)
        );
        assert_eq!(
            progress_items[0]["playback-progress"]["watched"],
            json!(true)
        );
        assert_eq!(
            progress_items[0]["playback-progress"]["origin"],
            json!("plex")
        );
        let cursor = progress["next-cursor"].as_str().unwrap().to_owned();
        let progress_rest = f
            .service
            .host_data_list(
                &ctx,
                json!({"namespace": "playback_progress", "limit": 2, "cursor": cursor}),
                true,
            )
            .await
            .unwrap();
        assert_eq!(progress_rest["items"].as_array().unwrap().len(), 1);
        assert!(progress_rest["next-cursor"].is_null());

        // watch_history: newest first, bounded by last-watched-at, no cursor.
        let history = f
            .service
            .host_data_list(
                &ctx,
                json!({"namespace": "watch_history", "limit": 1}),
                false,
            )
            .await
            .unwrap();
        let history_items = history["items"].as_array().unwrap();
        assert_eq!(history_items.len(), 1);
        assert_eq!(
            history_items[0]["playback-progress"]["last-watched-at"],
            json!(at(20).to_rfc3339())
        );
        assert!(history["next-cursor"].is_null());
        let since_history = f
            .service
            .host_data_list(
                &ctx,
                json!({
                    "namespace": "watch_history",
                    "updated-since": at(15).to_rfc3339()
                }),
                false,
            )
            .await
            .unwrap();
        let since_items = since_history["items"].as_array().unwrap();
        assert_eq!(since_items.len(), 1);
        assert_eq!(
            since_items[0]["playback-progress"]["last-watched-at"],
            json!(at(20).to_rfc3339())
        );
    }
}

#[tokio::test]
async fn page_media_add_prepares_and_executes_through_hooks() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "media-add-plugin";
        let manifest = basic_manifest(
            slug,
            json!({
                "capabilities": {
                    "events:subscribe": ["media_item.added"],
                    "surfaces:page": true,
                    "surfaces:write": ["media:add"]
                },
                "page": {"title": "Add", "icon": "hero-film"}
            }),
        );
        f.service
            .install_sideload(manifest, b"fake-wasm".to_vec(), true, None)
            .await
            .unwrap();
        let (user_id, principal) = f.user(Role::User).await;
        f.hooks.state.lock().unwrap().metadata.insert(
            "tmdb:55".to_owned(),
            MetadataSummary {
                title: "Movie 55".to_owned(),
                year: Some(2025),
                poster_path: Some("/p55.jpg".to_owned()),
                media_type: "movie".to_owned(),
                content_rating: Some("PG".to_owned()),
                provider: "tmdb".to_owned(),
                provider_id: "55".to_owned(),
                genres: vec!["Action".to_owned()],
                origin_country: vec!["US".to_owned()],
                original_language: Some("en".to_owned()),
            },
        );
        let ctx = HostContext::new(slug, None, Handler::OnHttp, "inv-add")
            .with_user(user_id, "user", "sess-add");
        let outcome = f
            .service
            .page_media_add(&ctx, json!({"media-type": "movie", "tmdb-id": 55}))
            .await
            .unwrap();
        let WriteOutcome::NeedsConfirmation(pending_id) = outcome else {
            panic!("expected pending media-add confirmation");
        };
        let pending = f
            .service
            .pending(slug, user_id, "sess-add", &[])
            .await
            .unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].description, "Add Movie 55 (2025) to the library");
        let results = f
            .service
            .confirm_pending(slug, &principal, "sess-add", &[pending_id], "always")
            .await
            .unwrap();
        assert_eq!(results[0]["ok"], json!(true));
        assert_eq!(
            results[0]["result"]["media_item_id"],
            json!("11111111-1111-1111-1111-111111111111")
        );
        let calls = f.hooks.state.lock().unwrap().media_add_calls.clone();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, user_id);
        assert_eq!(calls[0].1.media_type, "movie");
        assert_eq!(calls[0].1.title, "Movie 55");
        assert_eq!(calls[0].1.year, Some(2025));
        assert_eq!(calls[0].1.tmdb_id, Some(55));

        // A second add recognizes the existing item as already in the library.
        f.hooks.state.lock().unwrap().already_in_library = true;
        let outcome = f
            .service
            .page_media_add(&ctx, json!({"media-type": "movie", "tmdb-id": 55}))
            .await
            .unwrap();
        let WriteOutcome::Done(result) = outcome else {
            panic!("expected an immediate write under the standing grant");
        };
        assert_eq!(result["status"], json!("already-in-library"));
    }
}

#[tokio::test]
async fn page_media_add_undo_removes_the_item_unless_in_use() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "media-add-undo-plugin";
        let manifest = basic_manifest(
            slug,
            json!({
                "capabilities": {
                    "events:subscribe": ["media_item.added"],
                    "surfaces:page": true,
                    "surfaces:write": ["media:add"]
                },
                "page": {"title": "Add", "icon": "hero-film"}
            }),
        );
        f.service
            .install_sideload(manifest, b"fake-wasm".to_vec(), true, None)
            .await
            .unwrap();
        let (user_id, principal) = f.user(Role::User).await;
        f.hooks.state.lock().unwrap().metadata.insert(
            "tmdb:55".to_owned(),
            MetadataSummary {
                title: "Movie 55".to_owned(),
                year: Some(2025),
                poster_path: None,
                media_type: "movie".to_owned(),
                content_rating: None,
                provider: "tmdb".to_owned(),
                provider_id: "55".to_owned(),
                genres: Vec::new(),
                origin_country: Vec::new(),
                original_language: None,
            },
        );
        let ctx = HostContext::new(slug, None, Handler::OnHttp, "inv-add-undo").with_user(
            user_id,
            "user",
            "sess-undo",
        );

        let added = Uuid::new_v4();
        f.hooks.state.lock().unwrap().next_added_id = Some(added);
        let outcome = f
            .service
            .page_media_add(&ctx, json!({"media-type": "movie", "tmdb-id": 55}))
            .await
            .unwrap();
        let WriteOutcome::NeedsConfirmation(pending_id) = outcome else {
            panic!("expected pending media-add confirmation");
        };
        let results = f
            .service
            .confirm_pending(slug, &principal, "sess-undo", &[pending_id], "always")
            .await
            .unwrap();
        assert_eq!(results[0]["ok"], json!(true));
        assert!(f.hooks.state.lock().unwrap().media.contains_key(&added));
        let entries = f.service.journal_list(slug, user_id, 10).await.unwrap();
        let entry = entries.into_iter().find(|e| e.op == "media_add").unwrap();
        let undone = f
            .service
            .journal_undo_entry(&principal, entry.id)
            .await
            .unwrap();
        assert_eq!(undone.status, "undone");
        assert!(!f.hooks.state.lock().unwrap().media.contains_key(&added));
        assert_eq!(f.hooks.state.lock().unwrap().deleted, vec![added]);

        let blocked = Uuid::new_v4();
        {
            let mut state = f.hooks.state.lock().unwrap();
            state.next_added_id = Some(blocked);
            state.in_use.insert(blocked);
        }
        let WriteOutcome::Done(result) = f
            .service
            .page_media_add(&ctx, json!({"media-type": "movie", "tmdb-id": 55}))
            .await
            .unwrap()
        else {
            panic!("expected an immediate write under the standing grant");
        };
        assert_eq!(result["media_item_id"], json!(blocked.to_string()));
        let entries = f.service.journal_list(slug, user_id, 10).await.unwrap();
        let entry = entries.into_iter().find(|e| e.status == "applied").unwrap();
        let err = f
            .service
            .journal_undo_entry(&principal, entry.id)
            .await
            .unwrap_err();
        assert!(matches!(err, UndoError::Conflict));
        assert!(f.hooks.state.lock().unwrap().media.contains_key(&blocked));
    }
}

#[tokio::test]
async fn host_watch_functions_forward_watched_at_and_reject_malformed() {
    for backend in backends() {
        let f = fixture(backend, None).await;
        let slug = "watch-host-plugin";
        let manifest = basic_manifest(
            slug,
            json!({"capabilities": {
                "events:subscribe": ["media_item.added"],
                "surfaces:write": ["playback:watched"]
            }}),
        );
        f.service
            .install_sideload(manifest, b"fake-wasm".to_vec(), true, None)
            .await
            .unwrap();
        let (user_id, _principal) = f.user(Role::User).await;
        let instance = instances::default_instance(f.db_conn(), slug)
            .await
            .unwrap()
            .unwrap();
        mydia_plugins::account_links::upsert_user_flow_link(
            f.db_conn(),
            f.clock.as_ref(),
            instance.id,
            user_id,
            mydia_plugins::account_links::UserLinkAttrs {
                access_token: Some("token".to_owned()),
                external_user_id: Some("remote".to_owned()),
                external_username: Some("alice".to_owned()),
                meta: Some(json!({})),
                status: Some("active".to_owned()),
                source: Some("device_flow".to_owned()),
            },
        )
        .await
        .unwrap();
        let movie_id = Uuid::new_v4();
        {
            let mut state = f.hooks.state.lock().unwrap();
            state.media.insert(
                movie_id,
                MediaItemProjection {
                    id: movie_id,
                    item_type: "movie".to_owned(),
                    title: "Remote Movie".to_owned(),
                    tmdb_id: Some(77),
                    ..MediaItemProjection::default()
                },
            );
            state.external.insert(("tmdb".to_owned(), 77), movie_id);
        }
        let ctx = HostContext::new(slug, Some(instance.id), Handler::OnEvent, "inv-watch");
        let at = "2024-01-02T03:04:05Z";
        let parsed = DateTime::<Utc>::from_timestamp(1_704_164_645, 0).unwrap();

        let result = f
            .service
            .host_ensure_watched(
                &ctx,
                json!({"user-id": user_id, "tmdb-id": 77, "watched-at": at}),
            )
            .await
            .unwrap();
        assert_eq!(result["status"], json!("changed"));
        {
            let state = f.hooks.state.lock().unwrap();
            assert_eq!(state.ensure_watched_calls.len(), 1);
            assert_eq!(state.ensure_watched_calls[0], (user_id, Some(parsed)));
        }
        let bad = f
            .service
            .host_ensure_watched(
                &ctx,
                json!({"user-id": user_id, "tmdb-id": 77, "watched-at": "next tuesday"}),
            )
            .await
            .unwrap_err();
        assert_eq!(bad.kind, PluginErrorType::InvalidRequest);

        let result = f
            .service
            .host_set_watch_state(
                &ctx,
                json!({
                    "user-id": user_id,
                    "tmdb-id": 77,
                    "position-seconds": 50,
                    "duration-seconds": 100,
                    "watched": false,
                    "watched-at": at
                }),
            )
            .await
            .unwrap();
        assert_eq!(result["status"], json!("changed"));
        let writes = f.hooks.state.lock().unwrap().progress_writes.clone();
        assert_eq!(writes.len(), 1);
        assert!(!writes[0].watched);
        assert_eq!(writes[0].position_seconds, Some(50));
        assert_eq!(writes[0].duration_seconds, Some(100));
        assert_eq!(writes[0].watched_at, Some(parsed));
        assert!(writes[0].authoritative_watched);

        let bad = f
            .service
            .host_set_watch_state(
                &ctx,
                json!({
                    "user-id": user_id,
                    "tmdb-id": 77,
                    "position-seconds": 50,
                    "watched": false,
                    "watched-at": 12345
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(bad.kind, PluginErrorType::InvalidRequest);
    }
}

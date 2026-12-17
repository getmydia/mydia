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
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::DbUuid;
use mydia_events::EventBus;
use mydia_plugins::Activation;
use mydia_plugins::configs;
use mydia_plugins::entities::plugin_logs;
use mydia_plugins::error::{PluginError, PluginErrorType};
use mydia_plugins::grants;
use mydia_plugins::hooks::{
    CollectionInput, CollectionRow, CollectionSnapshot, ContentRef, ExternalIds, FavoriteResult,
    MediaItemProjection, MetadataSummary, PlatformHooks, ProgressSnapshot, ProgressWrite,
    RequestInput, RequestRow, SearchHit, WatchWriteStatus,
};
use mydia_plugins::instances;
use mydia_plugins::kv;
use mydia_plugins::logs::{self, NewLog};
use mydia_plugins::page::{UndoError, WriteOutcome};
use mydia_plugins::runtime::{ContractVersion, GuestCall, GuestCallResult, GuestRuntime, Handler};
use mydia_plugins::shelves::{self, ShelfFillOutcome};
use mydia_plugins::{host_functions::HostContext, service::PluginsService};
use sea_orm::{ActiveModelTrait as _, Set};
use serde_json::{Value, json};
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";

#[derive(Default)]
struct FakeRuntimeState {
    running: HashSet<String>,
    calls: Vec<GuestCall>,
    responses: VecDeque<GuestCallResult>,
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
        let mut state = self.state.lock().unwrap();
        state.calls.push(call);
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
        _origin: &str,
    ) -> Result<WatchWriteStatus, PluginError> {
        let mut state = self.state.lock().unwrap();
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
                email: format!("u{}@example.com", Uuid::new_v4().simple()),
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
        let media_servers = mydia_media_servers::settings::runtime_servers(&f.config.current());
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

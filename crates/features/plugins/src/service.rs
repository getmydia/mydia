//! The plugins service: install/approve/revoke/remove lifecycle, settings,
//! declared configuration sync, bundled-plugin reconciliation, invocation
//! routing, update checks and event dispatch.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use chrono::{DateTime, Utc};
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_events::EventBus;
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_http::AppState;
use mydia_jobs::Jobs;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::capabilities;
use crate::configs::{self, ConfigChanges, ConfigRecord, Origin};
use crate::endpoints;
use crate::error::{PluginError, PluginErrorType};
use crate::event_selection;
use crate::hooks::{DefaultHooks, ExternalIds, PlatformHooks};
use crate::index::{self, BrowseResult, CatalogOrigin, Entry, FetchOptions, Source};
use crate::instances::{self, InstanceChanges, InstanceRecord};
use crate::manifest::{self, Manifest};
use crate::plugin::{Delivery, DescriptorOptions, Plugin};
use crate::registry::Registry;
use crate::runtime::{
    ContractVersion, GuestCall, GuestCallResult, Handler, LockMode, PluginRuntime,
};
use crate::runtime_config::{self, PluginSettings};
use crate::shelves;
use crate::sources::{self, SourceRecord};

const MIN_PAGE_WAIT_MS: u64 = 2_000;

/// The activity type the update check records.
const UPDATE_AVAILABLE: &str = "plugin.update_available";

/// Status returned by lifecycle mutations that may leave a plugin inactive.
#[derive(Debug, Clone)]
pub enum Activation {
    Active(Plugin),
    Inactive,
    Disabled,
}

/// A `plugins.*` runtime setting bundle.
pub fn plugin_settings(config: &ConfigHandle) -> PluginSettings {
    PluginSettings::from_config(&config.current())
}

/// The service over the plugin tables. Cheap to clone.
#[derive(Clone)]
pub struct PluginsService {
    pub(crate) db: Db,
    pub(crate) config: ConfigHandle,
    pub(crate) events: EventBus,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) registry: Arc<Registry>,
    pub(crate) runtime: Arc<PluginRuntime>,
    pub(crate) hooks: Arc<dyn PlatformHooks>,
    dispatcher: Arc<StdMutex<Option<tokio::task::JoinHandle<()>>>>,
    pub(crate) health: Arc<crate::health::InstanceHealthState>,
    pub(crate) setup_sessions: Arc<StdMutex<HashMap<Uuid, crate::setup::SetupSlot>>>,
}

impl std::fmt::Debug for PluginsService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginsService").finish_non_exhaustive()
    }
}

impl PluginsService {
    pub fn new(
        db: Db,
        config: ConfigHandle,
        events: EventBus,
        clock: Arc<dyn Clock>,
        hooks: Arc<dyn PlatformHooks>,
        backend: Arc<dyn crate::runtime::GuestRuntime>,
    ) -> Self {
        let runtime = Arc::new(PluginRuntime::new(
            backend,
            db.clone(),
            events.clone(),
            clock.clone(),
        ));
        Self {
            db,
            config,
            events,
            clock,
            registry: Registry::new(),
            runtime,
            hooks,
            dispatcher: Arc::new(StdMutex::new(None)),
            health: Arc::new(crate::health::InstanceHealthState::default()),
            setup_sessions: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    /// Builds the service with the default hooks and the wasmtime component
    /// host (used when no service was registered in `Services`).
    pub fn from_state(state: &AppState) -> Self {
        if let Some(service) = state.services.get::<PluginsService>() {
            return (*service).clone();
        }
        Self::new(
            state.db.clone(),
            state.config.clone(),
            state.events.clone(),
            state.clock.clone(),
            Arc::new(DefaultHooks::new(
                state.db.clone(),
                state.clock.clone(),
                state.events.clone(),
                state.config.clone(),
            )),
            crate::wasm_runtime::WasmtimeRuntime::new(),
        )
    }

    /// Hands the running service to the guest runtime backend so host
    /// functions can call the service API. Call after wrapping the service in
    /// an `Arc`.
    pub fn bind_backend(self: &Arc<Self>) {
        self.runtime.backend().bind_service(Arc::downgrade(self));
    }

    pub fn settings(&self) -> PluginSettings {
        plugin_settings(&self.config)
    }

    pub fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }

    pub fn runtime(&self) -> &Arc<PluginRuntime> {
        &self.runtime
    }

    pub fn hooks(&self) -> &Arc<dyn PlatformHooks> {
        &self.hooks
    }

    pub fn jobs(&self) -> Jobs {
        Jobs::new(self.db.clone(), self.clock.clone())
    }

    pub async fn list_configs(&self) -> Result<Vec<ConfigRecord>, PluginError> {
        configs::list_db_configs(&self.db).await
    }

    /// The newer version the last update check found for `config`, while it
    /// is still newer than the installed one. Elixir keeps its badge after
    /// the update is installed, until the event is pruned.
    pub async fn available_update(
        &self,
        config: &ConfigRecord,
    ) -> Result<Option<String>, PluginError> {
        let found = self
            .system()
            .system_actor_events(UPDATE_AVAILABLE, &config.slug, 1)
            .await?;
        Ok(found
            .first()
            .and_then(|event| event.metadata.get("latest_version"))
            .and_then(Value::as_str)
            .filter(|latest| configs::version_newer(latest, config.version.as_deref()))
            .map(str::to_owned))
    }

    /// The gated requests a plugin made, newest first (`network_events/1`).
    pub async fn network_requests(
        &self,
        slug: &str,
        limit: u64,
    ) -> Result<Vec<mydia_system::ActivityView>, PluginError> {
        Ok(self
            .system()
            .system_actor_events(crate::net_gate::HTTP_REQUEST, slug, limit)
            .await?)
    }

    fn system(&self) -> mydia_system::System {
        mydia_system::System::new(self.db.clone(), self.clock.clone())
    }

    pub async fn get_config(&self, slug: &str) -> Result<Option<ConfigRecord>, PluginError> {
        configs::get_by_slug(&self.db, slug).await
    }

    pub async fn fetch_config(&self, slug: &str) -> Result<ConfigRecord, PluginError> {
        configs::get_by_slug(&self.db, slug)
            .await?
            .ok_or_else(|| PluginError::not_found(format!("no installed plugin for slug {slug}")))
    }

    pub fn descriptor_from_config(&self, config: &ConfigRecord) -> Result<Plugin, PluginError> {
        let manifest_map = config.manifest.as_ref().ok_or_else(|| {
            PluginError::invalid_config(format!("plugin {} has no stored manifest", config.slug))
        })?;
        let mut manifest = Manifest::parse(manifest_map)?;
        // The row's slug is the installed identity: a manifest stored under a
        // since renamed slug parses to the new one.
        manifest.slug.clone_from(&config.slug);
        Ok(Plugin::from_manifest(
            &manifest,
            DescriptorOptions {
                granted_capabilities: config.granted_capabilities.clone(),
                enabled: true,
                source: Some("index".to_owned()),
                delivery: config.delivery(),
            },
        ))
    }

    // ── Lifecycle ─────────────────────────────────────────────────────────

    /// Installs a plugin from a catalog entry (`Plugins.install/2`).
    pub async fn install_entry(
        &self,
        entry: &Entry,
        grants: Option<Map<String, Value>>,
    ) -> Result<Activation, PluginError> {
        self.refuse_bundled(&entry.slug).await?;
        let settings = self.settings();
        let opts = FetchOptions {
            allow_private: false,
            max_bytes: None,
            timeout_ms: Some(settings.page_http_timeout_ms.max(1) as u64),
        };
        let (wasm, hash) =
            index::fetch_package(entry, &opts, Some(&self.events), &self.config.current()).await?;
        let grants = grants.unwrap_or_else(|| entry.manifest.capabilities.clone());
        let manifest_map = entry.manifest.to_map();
        let config = self
            .persist_install(
                entry,
                &manifest_map,
                &wasm,
                &hash,
                grants.clone(),
                entry.source_id,
                Some(entry.package_url.clone()),
            )
            .await?;
        self.deactivate(&entry.slug).await;
        let config = self.with_declared_settings(config).await?;
        self.finish_activation(config).await
    }

    /// Installs from local bytes and a manifest (`Plugins.install_file/3`).
    pub async fn install_sideload(
        &self,
        manifest_map: Value,
        wasm: Vec<u8>,
        approve_now: bool,
        source_url: Option<String>,
    ) -> Result<Activation, PluginError> {
        let manifest = Manifest::parse(&manifest_map)?;
        self.refuse_bundled(&manifest.slug).await?;
        let hash = index::sha256_hex(&wasm);
        let map = manifest.to_map();
        let entry = Entry {
            slug: manifest.slug.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            description: manifest.description.clone(),
            author: manifest.author.clone(),
            package_url: source_url.unwrap_or_else(|| {
                format!("file://sideload/{}.wasm", manifest.slug.replace('-', "_"))
            }),
            integrity: hash.clone(),
            manifest,
            source_url: None,
            source_id: None,
            source_name: None,
        };
        self.deactivate(&entry.slug).await;
        let config = self
            .persist_install(
                &entry,
                &map,
                &wasm,
                &hash,
                Map::new(),
                None,
                Some(entry.package_url.clone()),
            )
            .await?;
        let config = self.with_declared_settings(config).await?;
        if approve_now {
            self.approve(&config.slug).await
        } else {
            self.finish_activation(config).await
        }
    }

    #[allow(clippy::too_many_arguments, reason = "mirrors persist_install")]
    async fn persist_install(
        &self,
        entry: &Entry,
        manifest_map: &Value,
        wasm: &[u8],
        hash: &str,
        grants: Map<String, Value>,
        plugin_source_id: Option<Uuid>,
        source_url: Option<String>,
    ) -> Result<ConfigRecord, PluginError> {
        let existing = configs::get_by_slug(&self.db, &entry.slug).await?;
        let mut changes = ConfigChanges {
            slug: Some(entry.slug.clone()),
            name: Some(entry.name.clone()),
            version: Some(entry.version.clone()),
            source_url: Some(source_url.unwrap_or_else(|| entry.package_url.clone())),
            integrity_hash: Some(Some(hash.to_owned())),
            manifest: Some(Some(manifest_map.clone())),
            wasm_module: Some(Some(wasm.to_vec())),
            granted_capabilities: Some(grants.clone()),
            enabled: Some(!grants.is_empty()),
            ..ConfigChanges::default()
        };
        if existing.is_none() {
            let settings = event_selection::seed(manifest_map, Map::new());
            changes.settings = Some(settings);
        }
        changes.plugin_source_id = Some(plugin_source_id);
        configs::upsert_by_slug(&self.db, changes).await
    }

    async fn with_declared_settings(
        &self,
        config: ConfigRecord,
    ) -> Result<ConfigRecord, PluginError> {
        let _ = self.sync_declared_settings(&config.slug).await;
        Ok(configs::get_by_slug(&self.db, &config.slug)
            .await?
            .unwrap_or(config))
    }

    async fn finish_activation(&self, config: ConfigRecord) -> Result<Activation, PluginError> {
        if config.enabled {
            let plugin = self.activate_and_reload(&config).await?;
            Ok(Activation::Active(plugin))
        } else {
            Ok(Activation::Inactive)
        }
    }

    async fn refuse_bundled(&self, slug: &str) -> Result<(), PluginError> {
        if configs::get_by_slug(&self.db, slug)
            .await?
            .is_some_and(|c| c.source_url.as_deref() == Some("bundled"))
        {
            return Err(PluginError::invalid_config(format!(
                "{slug} is a bundled plugin; replace its bytes with PLUGINS_OVERRIDE_DIR instead"
            )));
        }
        Ok(())
    }

    /// Activates a config and updates the registry; on failure disables the
    /// row so an instance is never marked enabled with no live plugin.
    pub async fn activate_and_reload(&self, config: &ConfigRecord) -> Result<Plugin, PluginError> {
        match self.activate(config).await {
            Ok(plugin) => Ok(plugin),
            Err(error) => {
                let _ = configs::update_config(
                    &self.db,
                    config,
                    &ConfigChanges {
                        enabled: Some(false),
                        ..ConfigChanges::default()
                    },
                )
                .await;
                self.deactivate(&config.slug).await;
                Err(error)
            }
        }
    }

    /// Builds the descriptor and starts the plugin pool.
    pub async fn activate(&self, config: &ConfigRecord) -> Result<Plugin, PluginError> {
        let manifest_map = config.manifest.as_ref().ok_or_else(|| {
            PluginError::invalid_config(format!(
                "plugin {} has no manifest to activate",
                config.slug
            ))
        })?;
        let manifest = Manifest::parse(manifest_map)?;
        if config.source_url.as_deref() != Some("bundled") {
            check_host_version_floor(&config.slug, &manifest)?;
        }
        let wasm = self.resolve_artifact(config)?;
        let descriptor = self.descriptor_from_config(config)?;
        warn_stale_grant(&descriptor);
        match self.runtime.start_plugin(&config.slug, &wasm).await {
            Ok(_) => {
                self.registry.register(&config.slug, descriptor.clone());
                self.ensure_default_instance(&descriptor).await;
                Ok(descriptor)
            }
            Err(error)
                if matches!(
                    error.kind,
                    PluginErrorType::CompileFailed | PluginErrorType::InstantiateFailed
                ) =>
            {
                Err(PluginError::new(
                    PluginErrorType::HostVersion,
                    format!(
                        "plugin {} requires a newer Mydia host (incompatible plugin contract)",
                        config.slug
                    ),
                ))
            }
            Err(error) => Err(error),
        }
    }

    pub async fn deactivate(&self, slug: &str) {
        self.runtime.stop_plugin(slug).await;
        self.registry.unregister(slug);
    }

    /// Layered artifact resolution: override dir, DB blob, bundled dir.
    pub fn resolve_artifact(&self, config: &ConfigRecord) -> Result<Vec<u8>, PluginError> {
        let settings = self.settings();
        if let Some(dir) = settings.override_dir.as_deref() {
            let mut names = unique_names(&config.slug);
            if let Some(previous) = crate::renamed::previous_slug(&config.slug) {
                names.extend(unique_names(previous));
            }
            for name in names {
                let path = Path::new(dir).join(format!("{name}.wasm"));
                if let Some(bytes) = read_within(Path::new(dir), &path) {
                    tracing::info!(
                        slug = %config.slug,
                        path = %path.display(),
                        "plugin: activating bytes from override dir"
                    );
                    return Ok(bytes);
                }
            }
            tracing::debug!(slug = %config.slug, dir = %dir, "plugin: override dir set but no matching .wasm; falling through");
        }
        if let Some(bytes) = config.wasm_module.as_ref().filter(|b| !b.is_empty()) {
            return Ok(bytes.clone());
        }
        let dir = bundled_dir();
        let underscored = underscored(&config.slug);
        let path = dir.join(format!("{underscored}.wasm"));
        if let Some(bytes) = read_within(&dir, &path) {
            return Ok(bytes);
        }
        if let Some(bytes) = embedded_artifact(&config.slug) {
            return Ok(bytes.to_vec());
        }
        Err(PluginError::invalid_config(format!(
            "plugin {} has no artifact to activate",
            config.slug
        )))
    }

    /// Ensures a single-instance plugin has its default instance and merges
    /// the plugin config's settings into it.
    pub async fn ensure_default_instance(&self, plugin: &Plugin) {
        if plugin.multi_instance {
            return;
        }
        let _ = instances::default_instance(&self.db, &plugin.slug).await;
        if let Ok(Some(config)) = configs::get_by_slug(&self.db, &plugin.slug).await {
            let _ =
                instances::merge_default_settings(&self.db, &plugin.slug, &config.settings).await;
        }
    }

    /// Approves the full declared capability set and activates.
    pub async fn approve(&self, slug: &str) -> Result<Activation, PluginError> {
        let config = self.fetch_config(slug).await?;
        let manifest_map = config.manifest.as_ref().ok_or_else(|| {
            PluginError::invalid_config(format!("plugin {slug} has no stored manifest"))
        })?;
        let grants = crate::plugin::effective_grants(manifest_map, &config.settings);
        let updated = configs::update_config(
            &self.db,
            &config,
            &ConfigChanges {
                granted_capabilities: Some(grants),
                enabled: Some(true),
                ..ConfigChanges::default()
            },
        )
        .await?;
        let plugin = self.activate_and_reload(&updated).await?;
        Ok(Activation::Active(plugin))
    }

    /// Revokes every grant and deactivates, keeping the config row.
    pub async fn revoke(&self, slug: &str) -> Result<(), PluginError> {
        let config = self.fetch_config(slug).await?;
        configs::update_config(
            &self.db,
            &config,
            &ConfigChanges {
                granted_capabilities: Some(Map::new()),
                enabled: Some(false),
                ..ConfigChanges::default()
            },
        )
        .await?;
        self.deactivate(slug).await;
        shelves::purge(&self.db, slug).await?;
        Ok(())
    }

    /// Deletes a plugin config and its grants/pending writes/shelves.
    pub async fn remove(&self, slug: &str) -> Result<(), PluginError> {
        let config = self.fetch_config(slug).await?;
        if Origin::of(&config, &self.settings().index_url) == Origin::Bundled {
            return Err(PluginError::unsupported(
                "Bundled plugins can't be removed; disable it instead.",
            ));
        }
        configs::delete_config(&self.db, &config).await?;
        crate::grants::purge(&self.db, slug).await?;
        self.deactivate(slug).await;
        shelves::purge(&self.db, slug).await?;
        Ok(())
    }

    /// Enables or disables an installed plugin.
    pub async fn set_enabled(&self, slug: &str, enabled: bool) -> Result<Activation, PluginError> {
        let config = self.fetch_config(slug).await?;
        let updated = configs::update_config(
            &self.db,
            &config,
            &ConfigChanges {
                enabled: Some(enabled),
                ..ConfigChanges::default()
            },
        )
        .await?;
        if enabled {
            let plugin = self.activate_and_reload(&updated).await?;
            Ok(Activation::Active(plugin))
        } else {
            self.deactivate(slug).await;
            Ok(Activation::Disabled)
        }
    }

    /// Updates operator settings, recomputing the effective `net:http` grant.
    pub async fn update_settings(
        &self,
        slug: &str,
        new_settings: Map<String, Value>,
    ) -> Result<ConfigRecord, PluginError> {
        let config = self.fetch_config(slug).await?;
        if let Some(manifest_map) = config.manifest.as_ref() {
            let schema = manifest_map
                .get("settings_schema")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            runtime_config::validate_url_settings(&schema, &new_settings)
                .map_err(PluginError::invalid_request)?;
        }
        let mut merged = config.settings.clone();
        for (k, v) in &new_settings {
            merged.insert(k.clone(), v.clone());
        }
        let granted = match config.manifest.as_ref() {
            Some(manifest_map) => crate::plugin::recompute_http_grant(
                manifest_map,
                &config.settings,
                &merged,
                &config.granted_capabilities,
            ),
            None => config.granted_capabilities.clone(),
        };
        let updated = configs::update_config(
            &self.db,
            &config,
            &ConfigChanges {
                settings: Some(merged),
                granted_capabilities: Some(granted),
                ..ConfigChanges::default()
            },
        )
        .await?;
        let _ = instances::merge_default_settings(&self.db, slug, &new_settings).await;
        if updated.enabled {
            self.reregister_descriptor(&updated).await;
        }
        Ok(updated)
    }

    pub async fn reregister_descriptor(&self, config: &ConfigRecord) {
        match self.descriptor_from_config(config) {
            Ok(descriptor) => self.registry.register(&config.slug, descriptor),
            Err(error) => tracing::warn!(
                slug = %config.slug,
                %error,
                "could not refresh plugin after settings change"
            ),
        }
    }

    /// Merges admin-set role ceilings into a config.
    pub async fn put_ceilings(
        &self,
        slug: &str,
        ceilings: &Map<String, Value>,
    ) -> Result<ConfigRecord, PluginError> {
        crate::grants::validate_ceilings(ceilings)?;
        let config = self.fetch_config(slug).await?;
        let mut merged = config.role_ceilings.clone();
        for (k, v) in ceilings {
            merged.insert(k.clone(), v.clone());
        }
        configs::update_config(
            &self.db,
            &config,
            &ConfigChanges {
                role_ceilings: Some(merged),
                ..ConfigChanges::default()
            },
        )
        .await
    }

    pub fn ungranted_capabilities(config: &ConfigRecord) -> Map<String, Value> {
        let declared = config
            .manifest
            .as_ref()
            .and_then(|m| m.get("capabilities"))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        capabilities::ungranted(&declared, &config.granted_capabilities)
    }

    pub fn needs_reapproval(config: &ConfigRecord) -> bool {
        !config.granted_capabilities.is_empty() && !Self::ungranted_capabilities(config).is_empty()
    }

    // ── Boot / declared configuration ─────────────────────────────────────

    /// `Mydia.Plugins.register_plugins/0`: reconcile bundled plugins, persist
    /// declared sources/instances/settings, and activate enabled configs.
    pub async fn register_plugins(&self) {
        if let Err(error) = self.ensure_bundled().await {
            tracing::warn!(%error, "could not reconcile bundled plugins");
        }
        if let Err(error) = self.sync_declared_sources().await {
            tracing::warn!(%error, "could not sync declared plugin sources");
        }
        if let Err(error) = self.sync_runtime_instances().await {
            tracing::warn!(%error, "could not sync declared plugin instances");
        }
        if let Err(error) = self.sync_declared_settings_all().await {
            tracing::warn!(%error, "could not sync declared plugin settings");
        }
        match configs::list_db_configs(&self.db).await {
            Ok(configs) => {
                for config in configs.into_iter().filter(|c| c.enabled) {
                    if let Err(error) = self.activate(&config).await {
                        self.deactivate(&config.slug).await;
                        tracing::warn!(
                            slug = %config.slug,
                            %error,
                            "could not activate plugin"
                        );
                    }
                }
            }
            Err(error) => tracing::error!(%error, "could not list installed plugins"),
        }
    }

    /// Discovers bundled manifests and seeds/reconciles them.
    pub async fn ensure_bundled(&self) -> Result<(), PluginError> {
        let settings = self.settings();
        for (label, json) in bundled_manifests() {
            let raw: Value = match serde_json::from_str(&json) {
                Ok(v) => v,
                Err(error) => {
                    tracing::warn!(manifest = %label, %error, "could not load bundled manifest");
                    continue;
                }
            };
            let manifest = match Manifest::parse(&raw) {
                Ok(m) => m,
                Err(error) => {
                    tracing::warn!(manifest = %label, %error, "could not load bundled manifest");
                    continue;
                }
            };
            let manifest_map = manifest.to_map();
            let delivery = raw
                .get("delivery")
                .and_then(Value::as_str)
                .filter(|d| matches!(*d, "durable" | "inline"))
                .unwrap_or("inline");
            match configs::get_by_slug(&self.db, &manifest.slug).await? {
                None => {
                    let mut seed_map = Map::new();
                    seed_map.insert("delivery".into(), Value::String(delivery.to_owned()));
                    let settings_map = event_selection::seed(&manifest_map, seed_map);
                    let grants = crate::plugin::effective_grants(&manifest_map, &settings_map);
                    let config = configs::create_config(
                        &self.db,
                        ConfigChanges {
                            slug: Some(manifest.slug.clone()),
                            name: Some(manifest.name.clone()),
                            version: Some(manifest.version.clone()),
                            enabled: Some(true),
                            settings: Some(settings_map),
                            granted_capabilities: Some(grants),
                            source_url: Some("bundled".to_owned()),
                            manifest: Some(Some(manifest_map)),
                            ..ConfigChanges::default()
                        },
                    )
                    .await?;
                    let _ = self.sync_declared_settings(&config.slug).await;
                }
                Some(config) if config.source_url.as_deref() == Some("bundled") => {
                    let mut next_settings = config.settings.clone();
                    next_settings.insert("delivery".into(), Value::String(delivery.to_owned()));
                    let grants = crate::plugin::effective_grants(&manifest_map, &next_settings);
                    let mut changes = ConfigChanges::default();
                    if config.manifest.as_ref() != Some(&manifest_map) {
                        changes.manifest = Some(Some(manifest_map));
                    }
                    if config.settings != next_settings {
                        changes.settings = Some(next_settings);
                    }
                    if config.name != manifest.name {
                        changes.name = Some(manifest.name.clone());
                    }
                    if config.version.as_deref() != Some(manifest.version.as_str()) {
                        changes.version = Some(manifest.version.clone());
                    }
                    if config.granted_capabilities != grants {
                        changes.granted_capabilities = Some(grants);
                    }
                    if changes.manifest.is_some()
                        || changes.settings.is_some()
                        || changes.name.is_some()
                        || changes.version.is_some()
                        || changes.granted_capabilities.is_some()
                    {
                        let updated = configs::update_config(&self.db, &config, &changes).await?;
                        if updated.wasm_module.as_ref().is_some_and(|w| !w.is_empty()) {
                            let mut without_db = updated.clone();
                            without_db.wasm_module = None;
                            if self.resolve_artifact(&without_db).is_ok() {
                                configs::update_config(
                                    &self.db,
                                    &updated,
                                    &ConfigChanges {
                                        wasm_module: Some(None),
                                        integrity_hash: Some(None),
                                        ..ConfigChanges::default()
                                    },
                                )
                                .await?;
                            }
                        }
                    }
                    let _ = settings.index_url;
                }
                Some(_) => {}
            }
        }
        Ok(())
    }

    fn declared(&self) -> runtime_config::PluginsRuntime {
        match runtime_config::load_declared(&self.config.current()) {
            Ok(decl) => decl,
            Err(error) => {
                tracing::warn!(%error, "plugin configuration declarations are invalid");
                runtime_config::PluginsRuntime::default()
            }
        }
    }

    /// Persists every env/YAML declaration: catalogs, declared plugin
    /// settings and plugin instances.
    pub async fn sync_declarations(&self) -> Result<(), PluginError> {
        self.sync_declared_sources().await?;
        self.sync_runtime_instances().await?;
        self.sync_declared_settings_all().await?;
        Ok(())
    }

    pub async fn sync_declared_sources(&self) -> Result<(), PluginError> {
        let declarations = self.declared();
        for warning in declarations.warnings {
            tracing::warn!("{warning}");
        }
        let settings = self.settings();
        let warnings =
            sources::sync_declared(&self.db, &declarations.plugin_sources, &settings.index_url)
                .await?;
        for warning in warnings {
            tracing::warn!("{warning}");
        }
        Ok(())
    }

    pub async fn sync_declared_settings_all(&self) -> Result<(), PluginError> {
        let declarations = self.declared();
        let mut by_slug: HashMap<String, Map<String, Value>> = HashMap::new();
        let mut counts: HashMap<String, usize> = HashMap::new();
        for mut decl in declarations.plugin_settings {
            decl.slug = self.installed_slug(&decl.slug).await?;
            *counts.entry(decl.slug.clone()).or_default() += 1;
            let entry = by_slug.entry(decl.slug).or_default();
            for (k, v) in decl.settings {
                entry.insert(k, v);
            }
        }
        for (slug, count) in counts {
            if count > 1 {
                tracing::warn!(%slug, count, "plugin has settings declared multiple times; later keys win");
            }
        }
        for (slug, settings) in by_slug {
            if let Err(error) = self.apply_declared_settings(&slug, &settings).await {
                tracing::warn!(%slug, %error, "could not apply declared plugin settings");
            }
        }
        Ok(())
    }

    pub async fn sync_declared_settings(&self, slug: &str) -> Result<(), PluginError> {
        let declarations = self.declared();
        let mut merged = Map::new();
        let mut found = false;
        for decl in declarations.plugin_settings {
            if self.installed_slug(&decl.slug).await? == slug {
                found = true;
                for (k, v) in decl.settings {
                    merged.insert(k, v);
                }
            }
        }
        if !found {
            return Ok(());
        }
        self.apply_declared_settings(slug, &merged).await
    }

    /// The installed plugin a declaration names. A plugin still installed
    /// under a renamed slug keeps its declarations, so its settings never
    /// reach another plugin that holds the new slug.
    async fn installed_slug(&self, declared: &str) -> Result<String, PluginError> {
        let current = crate::renamed::current_slug(declared);
        if current == declared || configs::get_by_slug(&self.db, declared).await?.is_some() {
            return Ok(declared.to_owned());
        }
        Ok(current.to_owned())
    }

    async fn apply_declared_settings(
        &self,
        slug: &str,
        declared: &Map<String, Value>,
    ) -> Result<(), PluginError> {
        let Some(config) = configs::get_by_slug(&self.db, slug).await? else {
            tracing::info!(%slug, "plugin has declared settings but is not installed; they apply on install");
            return Ok(());
        };
        let schema = config
            .manifest
            .as_ref()
            .and_then(|m| m.get("settings_schema"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let known: HashSet<String> = schema
            .iter()
            .filter_map(|f| f.get("key").and_then(Value::as_str).map(str::to_owned))
            .collect();
        let mut accepted = Map::new();
        for (key, value) in declared {
            if !known.contains(key) {
                tracing::warn!(%slug, setting = %key, "ignoring declared setting its manifest does not define");
                continue;
            }
            let mut single = Map::new();
            single.insert(key.clone(), value.clone());
            if runtime_config::validate_url_settings(&schema, &single).is_err() {
                tracing::warn!(%slug, setting = %key, "ignoring declared setting: not a full http(s) URL");
                continue;
            }
            accepted.insert(key.clone(), value.clone());
        }
        if accepted.is_empty() {
            return Ok(());
        }
        let matches = accepted
            .iter()
            .all(|(k, v)| config.settings.get(k) == Some(v));
        if matches {
            instances::merge_default_settings(&self.db, slug, &accepted).await?;
        } else {
            self.update_settings(slug, accepted).await?;
        }
        Ok(())
    }

    /// The declared setting keys for a config's manifest that survive
    /// filtering (`DeclaredSettings.keys/1`).
    pub async fn declared_setting_keys(&self, config: &ConfigRecord) -> Vec<String> {
        let declarations = self.declared();
        let slug = &config.slug;
        let schema = config
            .manifest
            .as_ref()
            .and_then(|m| m.get("settings_schema"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let known: HashSet<String> = schema
            .iter()
            .filter_map(|f| f.get("key").and_then(Value::as_str).map(str::to_owned))
            .collect();
        let mut keys = Vec::new();
        for decl in declarations.plugin_settings {
            if self
                .installed_slug(&decl.slug)
                .await
                .map_or(true, |installed| installed != *slug)
            {
                continue;
            }
            for (key, value) in decl.settings {
                if !known.contains(&key) {
                    continue;
                }
                let mut single = Map::new();
                single.insert(key.clone(), value);
                if runtime_config::validate_url_settings(&schema, &single).is_ok()
                    && !keys.contains(&key)
                {
                    keys.push(key);
                }
            }
        }
        keys.sort();
        keys
    }

    /// Declarations translated from the deprecated `MEDIA_SERVER_<N>_*` /
    /// `media_servers:` Plex form (`RuntimeInstances.legacy_declarations/0`).
    pub fn legacy_declarations(&self) -> Vec<runtime_config::PluginInstanceDecl> {
        self.declared()
            .plugin_instances
            .into_iter()
            .filter(|decl| decl.legacy_source.is_some())
            .collect()
    }

    pub async fn sync_runtime_instances(&self) -> Result<(), PluginError> {
        let declarations = self.declared();
        let mut seen = HashSet::new();
        let mut kept: Vec<runtime_config::PluginInstanceDecl> = Vec::new();
        for decl in declarations.plugin_instances {
            if seen.insert((decl.plugin.clone(), decl.name.clone())) {
                kept.push(decl);
            } else {
                tracing::warn!(
                    plugin = %decl.plugin,
                    name = %decl.name,
                    "plugin declares instance more than once; skipping duplicate"
                );
            }
        }
        let mut keep_keys = HashSet::new();
        for decl in &kept {
            keep_keys.insert((decl.plugin.clone(), decl.name.clone()));
            let mut settings = decl.settings.clone();
            let token = settings
                .remove("token")
                .and_then(|v| v.as_str().map(str::to_owned));
            let url = settings
                .get("url")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let existing = instances::find_runtime(&self.db, &decl.plugin, &decl.name).await?;
            let changes = InstanceChanges {
                name: Some(decl.name.clone()),
                enabled: Some(decl.enabled),
                settings: Some(settings),
                runtime_key: Some(Some(decl.name.clone())),
                ..InstanceChanges::default()
            };
            let instance = match existing {
                Some(instance) => match instances::update(&self.db, &instance, changes).await {
                    Ok(i) => i,
                    Err(error) => {
                        tracing::warn!(plugin = %decl.plugin, name = %decl.name, %error, "could not apply declared plugin instance");
                        continue;
                    }
                },
                None => match instances::create(&self.db, &decl.plugin, changes).await {
                    Ok(i) => i,
                    Err(error) => {
                        tracing::warn!(plugin = %decl.plugin, name = %decl.name, %error, "could not apply declared plugin instance");
                        continue;
                    }
                },
            };
            let endpoints = match url.as_deref() {
                Some(url) if !url.is_empty() => match endpoints::endpoint_from_url(url) {
                    Some(endpoint) => vec![endpoint],
                    None => {
                        tracing::warn!(plugin = %instance.plugin_slug, name = %instance.name, url = %url, "plugin instance url is not a usable http(s) endpoint");
                        Vec::new()
                    }
                },
                _ => {
                    if token.is_some() {
                        tracing::warn!(plugin = %instance.plugin_slug, name = %instance.name, "plugin instance declares a token but no url");
                    }
                    Vec::new()
                }
            };
            let instance = instances::replace_endpoints(&self.db, &instance, endpoints).await?;
            match token.filter(|t| !t.is_empty()) {
                Some(token) => {
                    crate::account_links::put_credential(
                        &self.db,
                        self.clock.as_ref(),
                        instance.id,
                        "owner",
                        &token,
                    )
                    .await?;
                }
                None => {
                    if let Some(link) =
                        crate::account_links::credential(&self.db, instance.id, "owner").await?
                    {
                        crate::account_links::delete(&self.db, &link).await?;
                    }
                }
            }
        }
        // Release undeclared runtime instances as disabled UI-managed rows.
        for decl in self.declared().plugin_instances {
            let _ = decl;
        }
        for slug in self
            .list_configs()
            .await?
            .into_iter()
            .map(|c| c.slug)
            .collect::<Vec<_>>()
        {
            for instance in instances::list(&self.db, &slug).await? {
                let Some(runtime_key) = instance.runtime_key.as_deref() else {
                    continue;
                };
                if !keep_keys.contains(&(instance.plugin_slug.clone(), runtime_key.to_owned())) {
                    tracing::warn!(
                        plugin = %instance.plugin_slug,
                        name = %instance.name,
                        "plugin instance is no longer declared in config; keeping it disabled"
                    );
                    let _ = instances::update(
                        &self.db,
                        &instance,
                        InstanceChanges {
                            runtime_key: Some(None),
                            enabled: Some(false),
                            ..InstanceChanges::default()
                        },
                    )
                    .await;
                }
            }
        }
        Ok(())
    }

    // ── Catalog / updates ─────────────────────────────────────────────────

    pub async fn index_sources(&self) -> Result<Vec<Source>, PluginError> {
        let settings = self.settings();
        let rows = sources::list_sources(&self.db).await?;
        Ok(index::sources(&settings, &rows))
    }

    pub async fn fetch_catalog(&self, source: &Source) -> Result<Vec<Entry>, PluginError> {
        let settings = self.settings();
        let opts = FetchOptions {
            allow_private: false,
            max_bytes: None,
            timeout_ms: Some(settings.page_http_timeout_ms.max(1) as u64),
        };
        let result =
            index::fetch_catalog(source, &opts, Some(&self.events), &self.config.current()).await;
        match &result {
            Ok(entries) => {
                sources::record_fetch(&self.db, source.id, Ok((None, entries.len()))).await?;
            }
            Err(error) => {
                sources::record_fetch(&self.db, source.id, Err(error.to_string())).await?;
            }
        }
        result
    }

    pub async fn preview_source(&self, url: &str) -> Result<index::SourcePreview, PluginError> {
        let opts = FetchOptions::default();
        index::preview_source(url, &opts, Some(&self.events), &self.config.current()).await
    }

    pub async fn add_source(
        &self,
        changes: sources::SourceChanges,
        allow_private: bool,
    ) -> Result<SourceRecord, PluginError> {
        let official = self.settings().index_url;
        sources::add_source(&self.db, changes, &official, allow_private).await
    }

    pub async fn remove_source(&self, id: Uuid) -> Result<(), PluginError> {
        let source = sources::get_source(&self.db, id)
            .await?
            .ok_or_else(|| PluginError::not_found("plugin source not found"))?;
        sources::remove_source(&self.db, &source).await
    }

    pub async fn list_sources(&self) -> Result<Vec<SourceRecord>, PluginError> {
        sources::list_sources(&self.db).await
    }

    pub async fn browse(&self) -> BrowseResult {
        let sources = match self.index_sources().await {
            Ok(s) => s,
            Err(error) => {
                return BrowseResult {
                    status: "empty",
                    error: Some(error.to_string()),
                    source_count: 0,
                    failed_count: 1,
                    ..BrowseResult::default()
                };
            }
        };
        let installed = self.list_configs().await.unwrap_or_default();
        let rows = self.list_sources().await.unwrap_or_default();
        let source_count = sources.len();
        let mut entries = Vec::new();
        let mut error: Option<String> = None;
        let mut failed = 0;
        for source in &sources {
            match self.fetch_catalog(source).await {
                Ok(found) => entries.extend(found),
                Err(err) => {
                    failed += 1;
                    if error.is_none() {
                        error = Some(err.to_string());
                    }
                }
            }
        }
        let settings = self.settings();
        let name_for = |id: Uuid| index::source_name_for(&rows, id);
        let catalog = index::classify_catalog(&entries, &installed, &settings, &name_for);
        BrowseResult {
            status: if catalog.is_empty() {
                "empty"
            } else {
                "available"
            },
            catalog,
            error,
            source_count,
            failed_count: failed,
        }
    }

    /// `Plugins.check_for_updates/1`: fetches every source and emits
    /// `plugin.update_available` records for newer versions.
    pub async fn check_for_updates(&self) -> Vec<UpdateInfo> {
        let installed = match configs::list_db_configs(&self.db).await {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        if installed.is_empty() {
            return Vec::new();
        }
        let sources = match self.index_sources().await {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let mut entries = Vec::new();
        for source in &sources {
            match self.fetch_catalog(source).await {
                Ok(found) => entries.extend(found),
                Err(error) => {
                    tracing::warn!(url = %source.url, %error, "update check could not fetch catalog");
                }
            }
        }
        let updates = detect_updates(&installed, &entries, &self.settings().index_url);
        for update in &updates {
            self.events.publish(ActivityRecord {
                category: "plugin".to_owned(),
                kind: UPDATE_AVAILABLE.to_owned(),
                actor_type: Some("system".to_owned()),
                actor_id: Some(update.slug.clone()),
                resource_type: None,
                resource_id: None,
                severity: Severity::Info,
                metadata: json!({
                    "slug": update.slug,
                    "current_version": update.current,
                    "latest_version": update.latest,
                }),
            });
        }
        updates
    }

    // ── Invocation ────────────────────────────────────────────────────────

    fn default_timeout(&self, handler: Handler) -> u64 {
        let settings = self.settings();
        let ms = match handler {
            Handler::OnSchedule => settings.schedule_timeout_ms,
            Handler::Setup => settings.setup_timeout_ms,
            Handler::OnHttp | Handler::FillShelf => settings.page_timeout_ms,
            Handler::OnEvent | Handler::CheckHealth => settings.invocation_timeout_ms,
        };
        u64::try_from(ms.max(1)).unwrap_or(1)
    }

    /// Calls a guest handler with contract gating and single-flight.
    pub async fn call_guest(
        &self,
        slug: &str,
        handler: Handler,
        payload: Value,
        opts: GuestCallOptions,
    ) -> Result<GuestCallResult, PluginError> {
        if !self.runtime.is_running(slug) {
            return Err(PluginError::not_found(format!(
                "plugin {slug} is not running"
            )));
        }
        let contract = self
            .runtime
            .contract_version(slug)
            .unwrap_or(ContractVersion::V15);
        if matches!(handler, Handler::Setup | Handler::CheckHealth) && !contract.typed_exports() {
            return Err(PluginError::unsupported(format!(
                "plugin {slug} does not implement {} (contract < 1.5)",
                handler.as_str()
            )));
        }
        if handler == Handler::FillShelf && !contract.shelf_exports() {
            return Err(PluginError::unsupported(format!(
                "plugin {slug} does not implement fill-shelf (contract < 1.6)"
            )));
        }
        let settings = self.settings();
        let call = GuestCall {
            slug: slug.to_owned(),
            invocation_id: Uuid::new_v4().to_string(),
            instance_id: opts.instance_id,
            test_run: opts.test_run,
            handler,
            payload,
            acting_user_id: opts.acting_user_id,
            role: opts.role,
            session_id: opts.session_id,
            timeout_ms: opts
                .timeout_ms
                .unwrap_or_else(|| self.default_timeout(handler)),
            memory_limit_bytes: u64::try_from(settings.memory_limit_bytes.max(0)).unwrap_or(0),
            fuel_enabled: settings.fuel_enabled,
            fuel_limit: settings.fuel_limit,
        };
        let lock_key = match handler {
            Handler::OnHttp => {
                let Some(user) = opts.acting_user_id else {
                    return Err(PluginError::invalid_request(
                        "page invocations need an acting user",
                    ));
                };
                format!("{slug}:user:{user}")
            }
            Handler::FillShelf => {
                let Some(user) = opts.acting_user_id else {
                    return Err(PluginError::invalid_request(
                        "shelf fills need an acting user",
                    ));
                };
                format!("{slug}:shelf:{user}")
            }
            _ => opts
                .instance_id
                .map_or_else(|| slug.to_owned(), |id| format!("{slug}:{id}")),
        };
        let mode = match handler {
            Handler::OnSchedule | Handler::FillShelf => LockMode::Skip,
            Handler::OnHttp => {
                LockMode::WaitUpTo(std::time::Duration::from_millis(MIN_PAGE_WAIT_MS))
            }
            _ => LockMode::Wait,
        };
        self.runtime.call_with_key(&lock_key, mode, call).await
    }

    /// Invokes one instance for an event.
    pub async fn invoke_instance_event(
        &self,
        plugin: &Plugin,
        instance: &InstanceRecord,
        event: &PluginEvent,
    ) -> Result<GuestCallResult, PluginError> {
        if plugin.delivery == Delivery::Durable {
            crate::jobs::enqueue_delivery(
                &self.jobs(),
                &plugin.slug,
                instance.id,
                build_payload(event),
            )
            .await?;
            return Ok(GuestCallResult::Json(json!({"queued": true})));
        }
        let mut payload = build_payload(event);
        if let Value::Object(map) = &mut payload {
            map.insert("config".into(), Value::Object(instance.config_for()));
        }
        self.call_guest(
            &plugin.slug,
            Handler::OnEvent,
            payload,
            GuestCallOptions {
                instance_id: Some(instance.id),
                ..GuestCallOptions::default()
            },
        )
        .await
    }

    /// Fans an event to every enabled subscribed instance of `plugin`.
    pub async fn invoke_plugin(
        &self,
        plugin: &Plugin,
        event: &PluginEvent,
    ) -> Result<Vec<Result<GuestCallResult, PluginError>>, PluginError> {
        let instances = instances::list_enabled(&self.db, &plugin.slug).await?;
        let mut results = Vec::new();
        for instance in instances {
            if !event_selection::wants(plugin, Some(&instance.settings), &event.event_type) {
                continue;
            }
            let result = self.invoke_instance_event(plugin, &instance, event).await;
            results.push(result);
        }
        Ok(results)
    }

    pub async fn invoke_plugin_schedule(
        &self,
        slug: &str,
        instance_id: Uuid,
    ) -> Result<GuestCallResult, PluginError> {
        let instance = instances::get_in_slug(&self.db, slug, instance_id)
            .await?
            .ok_or_else(|| {
                PluginError::not_found(format!("instance {instance_id} not found for {slug}"))
            })?;
        let now = self.clock.now().timestamp();
        let payload = json!({
            "slug": slug,
            "now": now,
            "config": instance.config_for(),
        });
        self.call_guest(
            slug,
            Handler::OnSchedule,
            payload,
            GuestCallOptions {
                instance_id: Some(instance.id),
                ..GuestCallOptions::default()
            },
        )
        .await
    }

    pub async fn invoke_setup(
        &self,
        slug: &str,
        instance_id: Uuid,
        step: &str,
        input_json: &str,
        state_json: &str,
    ) -> Result<GuestCallResult, PluginError> {
        let plugin = self.setup_capable(slug)?;
        let instance = self.fetch_instance(slug, instance_id).await?;
        let payload = json!({
            "step": step,
            "input_json": input_json,
            "state_json": state_json,
            "config": instance.config_for(),
        });
        let _ = plugin;
        self.call_guest(
            slug,
            Handler::Setup,
            payload,
            GuestCallOptions {
                instance_id: Some(instance.id),
                ..GuestCallOptions::default()
            },
        )
        .await
    }

    pub async fn invoke_check_health(
        &self,
        slug: &str,
        instance_id: Uuid,
    ) -> Result<GuestCallResult, PluginError> {
        let _ = self.setup_capable(slug)?;
        let instance = self.fetch_instance(slug, instance_id).await?;
        self.call_guest(
            slug,
            Handler::CheckHealth,
            json!({}),
            GuestCallOptions {
                instance_id: Some(instance.id),
                ..GuestCallOptions::default()
            },
        )
        .await
    }

    pub async fn invoke_fill_shelf(
        &self,
        slug: &str,
        shelf_key: &str,
        user_id: Uuid,
        role: String,
        exclude: Vec<Value>,
        feedback: Vec<Value>,
        limit: u32,
        now: DateTime<Utc>,
    ) -> Result<Vec<Value>, PluginError> {
        let instance = instances::default_instance(&self.db, slug).await?;
        let config = config_for_fill(instance.as_ref(), &self.fetch_config(slug).await?);
        let payload = json!({
            "shelf": shelf_key,
            "exclude": exclude,
            "feedback": feedback,
            "limit": limit,
            "now": now.timestamp(),
            "config": config,
        });
        let result = self
            .call_guest(
                slug,
                Handler::FillShelf,
                payload,
                GuestCallOptions {
                    instance_id: instance.as_ref().map(|i| i.id),
                    acting_user_id: Some(user_id),
                    role: Some(role),
                    ..GuestCallOptions::default()
                },
            )
            .await?;
        match result {
            GuestCallResult::Shelf(items) => Ok(items),
            other => Err(PluginError::invalid_output(format!(
                "fill-shelf returned unexpected result: {other:?}"
            ))),
        }
    }

    fn setup_capable(&self, slug: &str) -> Result<Plugin, PluginError> {
        let plugin = self
            .registry
            .lookup(slug)
            .map_err(|_| PluginError::not_found(format!("plugin {slug} is not running")))?;
        if !plugin.setup {
            return Err(PluginError::unsupported(format!(
                "plugin {slug} does not declare setup in its manifest"
            )));
        }
        Ok(plugin)
    }

    async fn fetch_instance(
        &self,
        slug: &str,
        instance_id: Uuid,
    ) -> Result<InstanceRecord, PluginError> {
        instances::get_in_slug(&self.db, slug, instance_id)
            .await?
            .ok_or_else(|| {
                PluginError::not_found(format!("instance {instance_id} not found for {slug}"))
            })
    }

    /// Fires a synthetic event at a plugin (`Plugins.test_invoke/2`).
    pub async fn test_invoke(&self, slug: &str, event_type: &str) -> Result<(), PluginError> {
        let plugin = self
            .registry
            .lookup(slug)
            .map_err(|_| PluginError::not_found("plugin is not running"))?;
        let instance = if plugin.multi_instance {
            instances::list_enabled(&self.db, slug)
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| PluginError::not_found("plugin has no enabled instance to test"))?
        } else {
            instances::default_instance(&self.db, slug)
                .await?
                .ok_or_else(|| PluginError::not_found("plugin has no instance to test"))?
        };
        let event = TestEvent::build(event_type);
        let mut payload = build_payload(&event);
        if let Value::Object(map) = &mut payload {
            map.insert("config".into(), Value::Object(instance.config_for()));
        }
        let service = self.clone();
        let slug = slug.to_owned();
        let instance_id = instance.id;
        tokio::spawn(async move {
            let result = service
                .call_guest(
                    &slug,
                    Handler::OnEvent,
                    payload,
                    GuestCallOptions {
                        instance_id: Some(instance_id),
                        test_run: true,
                        ..GuestCallOptions::default()
                    },
                )
                .await;
            if let Err(error) = result {
                tracing::warn!(%slug, %error, "plugin test invocation failed");
            }
        });
        Ok(())
    }

    // ── Dispatcher ────────────────────────────────────────────────────────

    pub fn start_dispatcher(&self) {
        let mut slot = self
            .dispatcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_some() {
            return;
        }
        let service = self.clone();
        let mut receiver = self.events.subscribe_all();
        let handle = tokio::spawn(async move {
            loop {
                match receiver.recv().await {
                    Ok(envelope) => service.dispatch_envelope(envelope).await,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(skipped, "plugin dispatcher lagged");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        *slot = Some(handle);
    }

    pub fn stop_dispatcher(&self) {
        let mut slot = self
            .dispatcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(handle) = slot.take() {
            handle.abort();
        }
    }

    async fn dispatch_envelope(&self, envelope: mydia_events::Envelope) {
        // Only a stored entry reaches plugins: Elixir's dispatcher handles
        // `{:event_created, %Event{}}`, broadcast after the insert, so an
        // `activity.record` that fails to store (or has not stored yet) never
        // dispatches.
        if envelope.topic != "activity.created" {
            return;
        }
        let Some(event) = PluginEvent::from_bus_envelope(&envelope) else {
            return;
        };
        if !manifest::EVENT_CATALOG.contains(&event.event_type.as_str()) {
            return;
        }
        let origin = event.origin.clone();
        let event_type = event.event_type.clone();
        let _ = shelves::mark_stale(&self.db, &self.registry, &event, self.clock.now()).await;
        let plugins = self.registry.list();
        for plugin in plugins {
            if !plugin.enabled {
                continue;
            }
            if is_suppressed(origin.as_deref(), &plugin.slug) {
                continue;
            }
            if !plugin.events.iter().any(|e| e == &event_type) {
                continue;
            }
            let service = self.clone();
            let plugin = plugin.clone();
            let event = event.clone();
            tokio::spawn(async move {
                if let Err(error) = service.invoke_plugin(&plugin, &event).await {
                    tracing::warn!(slug = %plugin.slug, %error, "plugin dispatch error");
                }
            });
        }
    }

    /// Dispatches an event directly (used by tests and `after_start` hooks).
    pub async fn dispatch_event(&self, event: &PluginEvent) {
        if !manifest::EVENT_CATALOG.contains(&event.event_type.as_str()) {
            return;
        }
        let _ = shelves::mark_stale(&self.db, &self.registry, event, self.clock.now()).await;
        let plugins = self.registry.list();
        for plugin in plugins {
            if !plugin.enabled {
                continue;
            }
            if is_suppressed(event.origin.as_deref(), &plugin.slug) {
                continue;
            }
            if !plugin.events.iter().any(|e| e == &event.event_type) {
                continue;
            }
            let _ = self.invoke_plugin(&plugin, event).await;
        }
    }
}

fn config_for_fill(instance: Option<&InstanceRecord>, config: &ConfigRecord) -> Map<String, Value> {
    match instance {
        Some(instance) => instance.config_for(),
        None => config.settings.clone(),
    }
}

fn unique_names(slug: &str) -> Vec<String> {
    let underscored = underscored(slug);
    if underscored == slug {
        vec![slug.to_owned()]
    } else {
        vec![slug.to_owned(), underscored]
    }
}

fn underscored(slug: &str) -> String {
    slug.replace('-', "_")
}

/// Reads `path` only when it stays under `dir`.
fn read_within(dir: &Path, path: &Path) -> Option<Vec<u8>> {
    let canonical_dir = std::fs::canonicalize(dir).ok()?;
    let canonical_path = std::fs::canonicalize(path).ok()?;
    if !canonical_path.starts_with(&canonical_dir) {
        return None;
    }
    std::fs::read(canonical_path).ok()
}

/// The bundled plugin manifests the Elixir release ships in `priv/plugins`,
/// compiled into the binary (copies of the files at the baseline commit).
const EMBEDDED_MANIFESTS: [(&str, &str); 3] = [
    ("plex.json", include_str!("../bundled/plex.json")),
    (
        "simkl_sync.json",
        include_str!("../bundled/simkl_sync.json"),
    ),
    (
        "webhook_notifier.json",
        include_str!("../bundled/webhook_notifier.json"),
    ),
];

/// The bundled plugin `.wasm` artifacts Elixir ships in `priv/plugins`,
/// compiled into the binary beside the embedded manifests.
const EMBEDDED_ARTIFACTS: [(&str, &[u8]); 3] = [
    ("plex.wasm", include_bytes!("../bundled/plex.wasm")),
    (
        "simkl_sync.wasm",
        include_bytes!("../bundled/simkl_sync.wasm"),
    ),
    (
        "webhook_notifier.wasm",
        include_bytes!("../bundled/webhook_notifier.wasm"),
    ),
];

/// The embedded artifact for `slug`, unless `MYDIA_BUNDLED_PLUGINS_DIR`
/// selects an explicit directory (which then is the only bundled source).
fn embedded_artifact(slug: &str) -> Option<&'static [u8]> {
    if std::env::var_os("MYDIA_BUNDLED_PLUGINS_DIR").is_some() {
        return None;
    }
    let underscored = underscored(slug);
    let expected = format!("{underscored}.wasm");
    let literal = format!("{slug}.wasm");
    EMBEDDED_ARTIFACTS
        .iter()
        .find(|(name, _)| *name == expected || *name == literal)
        .map(|(_, bytes)| *bytes)
}

/// Every bundled manifest as `(label, JSON text)`: the `*.json` files of
/// [`bundled_dir`], then the embedded manifests of slugs it does not shadow.
/// `MYDIA_BUNDLED_PLUGINS_DIR` set means that directory alone (tests and dev
/// control exactly what is bundled).
fn bundled_manifests() -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(bundled_dir()) {
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
            .collect();
        paths.sort();
        for path in paths {
            if let Ok(json) = std::fs::read_to_string(&path) {
                found.push((path.display().to_string(), json));
            }
        }
    }
    if std::env::var_os("MYDIA_BUNDLED_PLUGINS_DIR").is_none() {
        for (name, json) in EMBEDDED_MANIFESTS {
            let slug = |text: &str| {
                serde_json::from_str::<Value>(text)
                    .ok()
                    .and_then(|v| v.get("slug").and_then(Value::as_str).map(str::to_owned))
            };
            let embedded_slug = slug(json);
            if embedded_slug.is_some() && found.iter().any(|(_, text)| slug(text) == embedded_slug)
            {
                continue;
            }
            found.push((format!("embedded:{name}"), json.to_owned()));
        }
    }
    found
}

/// Bundled plugin artifacts directory (`priv/plugins`, or the env override
/// for tests/dev).
pub fn bundled_dir() -> PathBuf {
    std::env::var_os("MYDIA_BUNDLED_PLUGINS_DIR")
        .map_or_else(|| PathBuf::from("priv/plugins"), PathBuf::from)
}

fn warn_stale_grant(descriptor: &Plugin) {
    let ungranted = descriptor.ungranted_capabilities();
    if !ungranted.is_empty() {
        tracing::warn!(
            slug = %descriptor.slug,
            ungranted = %capabilities::summary(&ungranted),
            "plugin requests capabilities it was not granted; calls into those are denied until re-approved"
        );
    }
}

pub fn host_version() -> String {
    std::env::var("MYDIA_PLUGIN_HOST_VERSION")
        .unwrap_or_else(|_| mydia_http::build_version().to_owned())
}

fn check_host_version_floor(slug: &str, manifest: &Manifest) -> Result<(), PluginError> {
    let Some(floor) = manifest.min_host_version.as_deref() else {
        return Ok(());
    };
    let host = host_version();
    if configs::host_meets_floor(floor, &host) {
        Ok(())
    } else {
        Err(PluginError::new(
            PluginErrorType::HostVersion,
            format!("plugin {slug} requires Mydia >= {floor} (host is {host})"),
        ))
    }
}

/// Options for one guest invocation.
#[derive(Debug, Clone, Default)]
pub struct GuestCallOptions {
    pub instance_id: Option<Uuid>,
    pub test_run: bool,
    pub acting_user_id: Option<Uuid>,
    pub role: Option<String>,
    pub session_id: Option<String>,
    pub timeout_ms: Option<u64>,
}

/// A lifecycle event delivered to plugins (`Plugins.build_payload/1`).
#[derive(Debug, Clone, Default)]
pub struct PluginEvent {
    pub event_type: String,
    pub category: Option<String>,
    pub severity: Option<String>,
    pub actor_type: Option<String>,
    pub actor_id: Option<String>,
    pub resource_type: Option<String>,
    pub resource_id: Option<String>,
    pub metadata: Value,
    pub origin: Option<String>,
}

impl PluginEvent {
    pub fn from_envelope(event_type: &str, payload: &Value) -> Self {
        let metadata = payload
            .get("metadata")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let origin = payload
            .get("origin")
            .and_then(Value::as_str)
            .or_else(|| metadata.get("origin").and_then(Value::as_str))
            .map(str::to_owned);
        let get_str = |key: &str| payload.get(key).and_then(Value::as_str).map(str::to_owned);
        Self {
            event_type: event_type.to_owned(),
            category: get_str("category"),
            severity: get_str("severity"),
            actor_type: get_str("actor_type"),
            actor_id: get_str("actor_id"),
            resource_type: get_str("resource_type"),
            resource_id: get_str("resource_id"),
            metadata,
            origin,
        }
    }

    /// Reads a real bus envelope into a plugin event. The shapes the bus
    /// carries are:
    ///
    /// * `activity.created`: `{"event": ActivityView}`, where `ActivityView`
    ///   spells the event type as `type` (Elixir's `{:event_created, %Event{}}`
    ///   after the row is stored).
    /// * `activity.record`: the flat [`ActivityRecord`], where the type is
    ///   spelled `kind` (the pre-insert record).
    /// * a plain payload with a top-level string `event` or `type`.
    pub fn from_bus_envelope(envelope: &mydia_events::Envelope) -> Option<Self> {
        let payload = &envelope.payload;
        if let Some(inner) = payload.get("event").filter(|value| value.is_object()) {
            let event_type = inner
                .get("type")
                .and_then(Value::as_str)
                .or_else(|| inner.get("kind").and_then(Value::as_str))?;
            return Some(Self::from_envelope(event_type, inner));
        }
        if let Some(event_type) = payload.get("event").and_then(Value::as_str) {
            return Some(Self::from_envelope(event_type, payload));
        }
        if let Some(kind) = payload.get("kind").and_then(Value::as_str) {
            return Some(Self::from_envelope(kind, payload));
        }
        let event_type = payload.get("type").and_then(Value::as_str)?;
        Some(Self::from_envelope(event_type, payload))
    }
}

/// Builds the dispatcher payload (`Plugins.build_payload/1`).
pub fn build_payload(event: &PluginEvent) -> Value {
    let mut map = Map::new();
    map.insert("event".into(), Value::String(event.event_type.clone()));
    map.insert(
        "category".into(),
        event.category.clone().map_or(Value::Null, Value::String),
    );
    map.insert(
        "severity".into(),
        event.severity.clone().map_or(Value::Null, Value::String),
    );
    map.insert(
        "actor_type".into(),
        event.actor_type.clone().map_or(Value::Null, Value::String),
    );
    map.insert(
        "actor_id".into(),
        event.actor_id.clone().map_or(Value::Null, Value::String),
    );
    map.insert(
        "resource_type".into(),
        event
            .resource_type
            .clone()
            .map_or(Value::Null, Value::String),
    );
    map.insert(
        "resource_id".into(),
        event.resource_id.clone().map_or(Value::Null, Value::String),
    );
    map.insert("metadata".into(), event.metadata.clone());
    Value::Object(map)
}

/// `Dispatcher.suppressed?/2`: never deliver an event back to the plugin
/// that originated it.
pub fn is_suppressed(origin: Option<&str>, slug: &str) -> bool {
    let Some(origin) = origin else {
        return false;
    };
    let own = format!("plugin:{slug}");
    origin == own
        || origin
            .strip_prefix(&own)
            .is_some_and(|rest| rest.starts_with(':'))
}

/// Synthetic event for the admin Test button (`Mydia.Plugins.TestEvent`).
pub struct TestEvent;

impl TestEvent {
    pub fn build(event_type: &str) -> PluginEvent {
        if let Some(rest) = event_type.strip_prefix("media_request.") {
            let _ = rest;
            let mut metadata = Map::new();
            metadata.insert("title".into(), Value::String("Test Movie".into()));
            metadata.insert("media_type".into(), Value::String("movie".into()));
            metadata.insert("year".into(), Value::from(2026));
            metadata.insert("test".into(), Value::Bool(true));
            metadata.insert("requester".into(), Value::String("Test User".into()));
            metadata.insert(
                "requester_notes".into(),
                Value::String("Sent from the Test button".into()),
            );
            metadata.insert("approved_by".into(), Value::String("Admin".into()));
            metadata.insert(
                "rejection_reason".into(),
                Value::String("Test rejection".into()),
            );
            PluginEvent {
                event_type: event_type.to_owned(),
                category: Some("requests".to_owned()),
                severity: Some("info".to_owned()),
                actor_type: Some("system".to_owned()),
                actor_id: Some("plugin_test".to_owned()),
                resource_type: Some("media_request".to_owned()),
                resource_id: Some(Uuid::new_v4().to_string()),
                metadata: Value::Object(metadata),
                origin: Some("test".to_owned()),
            }
        } else {
            PluginEvent {
                event_type: event_type.to_owned(),
                category: Some("media".to_owned()),
                severity: Some("info".to_owned()),
                actor_type: Some("system".to_owned()),
                actor_id: Some("plugin_test".to_owned()),
                resource_type: Some("media_item".to_owned()),
                resource_id: Some(Uuid::new_v4().to_string()),
                metadata: json!({
                    "title": "Test Movie",
                    "media_type": "movie",
                    "year": 2026,
                    "test": true,
                }),
                origin: Some("test".to_owned()),
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub slug: String,
    pub current: Option<String>,
    pub latest: String,
}

/// Pure update comparison (`Plugins.detect_updates/2`): only entries from
/// the installed plugin's own origin can update it.
pub fn detect_updates(
    installed: &[ConfigRecord],
    entries: &[Entry],
    official_url: &str,
) -> Vec<UpdateInfo> {
    let mut out = Vec::new();
    for config in installed {
        let origin = Origin::of(config, official_url);
        let candidates: Vec<&Entry> = entries
            .iter()
            .filter(|e| e.slug == config.slug)
            .filter(|e| origin_matches(&origin, &index::entry_origin(e)))
            .collect();
        let latest = candidates
            .iter()
            .map(|e| e.version.as_str())
            .filter(|v| !v.is_empty())
            .max_by(|a, b| {
                let (a_newer_than_b, b_newer_than_a) = (
                    configs::version_newer(a, Some(b)),
                    configs::version_newer(b, Some(a)),
                );
                match (a_newer_than_b, b_newer_than_a) {
                    (true, false) => std::cmp::Ordering::Greater,
                    (false, true) => std::cmp::Ordering::Less,
                    _ => std::cmp::Ordering::Equal,
                }
            });
        if let Some(latest) = latest
            && configs::version_newer(latest, config.version.as_deref())
        {
            out.push(UpdateInfo {
                slug: config.slug.clone(),
                current: config.version.clone(),
                latest: latest.to_owned(),
            });
        }
    }
    out
}

fn origin_matches(origin: &Origin, entry_origin: &CatalogOrigin) -> bool {
    match (origin, entry_origin) {
        (Origin::Official, CatalogOrigin::Official) => true,
        (Origin::Source(a), CatalogOrigin::Source(b)) => a == b,
        _ => false,
    }
}

/// Event matcher type alias hook (see `hooks.rs` for external IDs).
pub type MatcherExternalIds = ExternalIds;

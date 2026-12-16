//! Download client configuration CRUD and environment-declared runtime clients
//! (`Mydia.Settings.ServiceConfigs` download clients +
//! `Mydia.Config.Loader.DownloadClientEnv`).

use std::collections::BTreeMap;
use std::str::FromStr;

use mydia_db::types::{DbUuid, JsonMap, UtcSeconds};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    Set,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::error::DownloadsError;
use crate::model::{
    ClientConfig, ClientConfigInput, ClientType, valid_web_ui_url,
};
use crate::service::Downloads;
use crate::entities::download_client_configs;

pub const RUNTIME_CLIENT_PREFIX: &str = "runtime::download_client::";
const DEBRID_PROVIDERS: &[&str] = &["real_debrid", "all_debrid", "premiumize", "tor_box"];
const PRIORITY_KEYS: &[&str] = &["verylow", "low", "normal", "high", "veryhigh"];
const EXTERNAL_MODES: &[&str] = &["auto", "adopt", "category_only", "ignore"];

impl TryFrom<download_client_configs::Model> for ClientConfig {
    type Error = DownloadsError;

    fn try_from(model: download_client_configs::Model) -> Result<Self, Self::Error> {
        let client_type = ClientType::from_str(&model.r#type)
            .map_err(|_| DownloadsError::invalid("Invalid client type in database"))?;
        let connection_settings = model
            .connection_settings
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .unwrap_or_else(|| json!({}));
        let external_torrents = if model.external_torrents.is_empty() {
            "auto".to_owned()
        } else {
            model.external_torrents
        };
        Ok(Self {
            id: model.id.0.to_string(),
            name: model.name,
            client_type,
            enabled: model.enabled.unwrap_or(true),
            priority: model.priority.unwrap_or(1),
            host: model.host,
            port: model.port,
            use_ssl: model.use_ssl.unwrap_or(false),
            url_base: model.url_base,
            web_ui_url: model.web_ui_url,
            username: model.username,
            password: model.password,
            api_key: model.api_key,
            category: model.category,
            categories: model.categories.map_or_else(|| json!({}), |v| v.0),
            priority_profile: model.priority_profile.map_or_else(|| json!({}), |v| v.0),
            incomplete_grace_minutes: model
                .incomplete_grace_minutes
                .unwrap_or_else(|| if client_type == ClientType::Debrid { 1440 } else { 60 }),
            download_directory: model.download_directory,
            connection_settings,
            remove_completed: model.remove_completed.unwrap_or(false),
            external_torrents: if EXTERNAL_MODES.contains(&external_torrents.as_str()) {
                external_torrents
            } else {
                "auto".to_owned()
            },
            updated_by_id: model.updated_by_id.map(|id| id.0),
            inserted_at: Some(model.inserted_at.get()),
            updated_at: Some(model.updated_at.get()),
            runtime: false,
        })
    }
}

fn parse_uuid_id(id: &str) -> Option<Uuid> {
    Uuid::parse_str(id).ok()
}

fn nonempty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn validate_connection_settings(value: &Value) -> Result<(), DownloadsError> {
    if !value.is_object() {
        return Err(DownloadsError::invalid(
            "connection_settings must be a map",
        ));
    }
    Ok(())
}

fn validate_priority_profile(value: &Value) -> Result<(), DownloadsError> {
    if !value.is_object() {
        return Err(DownloadsError::invalid("priority_profile must be a map"));
    }
    let Some(map) = value.as_object() else {
        return Ok(());
    };
    let invalid: Vec<&str> = map
        .keys()
        .map(String::as_str)
        .filter(|key| !PRIORITY_KEYS.contains(key))
        .collect();
    if invalid.is_empty() {
        Ok(())
    } else {
        Err(DownloadsError::invalid(format!(
            "priority_profile contains unknown priority key(s): {} (must be one of: {})",
            invalid.join(", "),
            PRIORITY_KEYS.join(", ")
        )))
    }
}

fn validate_web_ui_url_field(value: Option<&str>) -> Result<(), DownloadsError> {
    if let Some(url) = value
        && !url.is_empty()
        && !valid_web_ui_url(url)
    {
        return Err(DownloadsError::invalid(
            "web_ui_url must be an http:// or https:// address",
        ));
    }
    Ok(())
}

fn validate_config(config: &ClientConfig) -> Result<(), DownloadsError> {
    if config.name.trim().is_empty() {
        return Err(DownloadsError::invalid("name can't be blank"));
    }
    if crate::settings::reserved_built_in_name(&config.name) {
        return Err(DownloadsError::invalid(
            "name is reserved for the built-in torrent client",
        ));
    }
    if config.priority <= 0 {
        return Err(DownloadsError::invalid(
            "priority must be greater than 0",
        ));
    }
    if config.incomplete_grace_minutes <= 0 {
        return Err(DownloadsError::invalid(
            "incomplete_grace_minutes must be greater than 0",
        ));
    }
    if !config.categories.is_object() {
        return Err(DownloadsError::invalid("categories must be a map"));
    }
    validate_priority_profile(&config.priority_profile)?;
    validate_connection_settings(&config.connection_settings)?;
    validate_web_ui_url_field(config.web_ui_url.as_deref())?;
    if !EXTERNAL_MODES.contains(&config.external_torrents.as_str()) {
        return Err(DownloadsError::invalid(format!(
            "external_torrents must be one of: {}",
            EXTERNAL_MODES.join(", ")
        )));
    }
    if config.external_torrents == "category_only" && !config.client_type.category_capable() {
        return Err(DownloadsError::invalid(format!(
            "external_torrents category_only is not supported for {} clients, which do not report categories (supported: qbittorrent, transmission)",
            config.client_type
        )));
    }
    match config.client_type {
        ClientType::Blackhole => {
            let watch = config
                .connection_settings
                .get("watch_folder")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty());
            let completed = config
                .connection_settings
                .get("completed_folder")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty());
            if watch.is_none() || completed.is_none() {
                return Err(DownloadsError::invalid(
                    "connection_settings must include watch_folder and completed_folder",
                ));
            }
        }
        ClientType::Debrid => {
            let has_key = config
                .api_key
                .as_deref()
                .is_some_and(|v| !v.trim().is_empty());
            if !has_key {
                return Err(DownloadsError::invalid("api_key can't be blank"));
            }
            match config
                .connection_settings
                .get("provider")
                .and_then(Value::as_str)
            {
                Some(provider) if DEBRID_PROVIDERS.contains(&provider) => {}
                Some(provider) => {
                    return Err(DownloadsError::invalid(format!(
                        "connection_settings provider must be one of: {} (got {provider:?})",
                        DEBRID_PROVIDERS.join(", ")
                    )));
                }
                None => {
                    return Err(DownloadsError::invalid(format!(
                        "connection_settings must include provider (one of: {})",
                        DEBRID_PROVIDERS.join(", ")
                    )));
                }
            }
        }
        _network => {
            if config
                .host
                .as_deref()
                .is_none_or(|v| v.trim().is_empty())
            {
                return Err(DownloadsError::invalid("host can't be blank"));
            }
            match config.port {
                Some(port) if (1..=65535).contains(&port) => {}
                Some(_) => {
                    return Err(DownloadsError::invalid(
                        "port must be less than 65536 and greater than 0",
                    ));
                }
                None => return Err(DownloadsError::invalid("port can't be blank")),
            }
        }
    }
    Ok(())
}

fn apply_input(
    mut config: ClientConfig,
    input: &ClientConfigInput,
) -> Result<ClientConfig, DownloadsError> {
    if let Some(name) = &input.name {
        name.trim().clone_into(&mut config.name);
    }
    if let Some(client_type) = &input.client_type {
        config.client_type = ClientType::from_str(client_type).map_err(DownloadsError::invalid)?;
    }
    if let Some(enabled) = input.enabled {
        config.enabled = enabled;
    }
    if let Some(priority) = input.priority {
        config.priority = priority;
    }
    if let Some(host) = &input.host {
        config.host = nonempty(Some(host));
    }
    if let Some(port) = input.port {
        config.port = Some(port);
    }
    if let Some(use_ssl) = input.use_ssl {
        config.use_ssl = use_ssl;
    }
    if let Some(url_base) = &input.url_base {
        config.url_base = nonempty(Some(url_base));
    }
    if let Some(web_ui_url) = &input.web_ui_url {
        config.web_ui_url = nonempty(Some(web_ui_url));
    }
    if let Some(username) = &input.username {
        config.username = nonempty(Some(username));
    }
    if let Some(password) = &input.password {
        config.password = nonempty(Some(password));
    }
    if let Some(api_key) = &input.api_key {
        config.api_key = nonempty(Some(api_key));
    }
    if let Some(category) = &input.category {
        config.category = nonempty(Some(category));
    }
    if let Some(categories) = &input.categories {
        config.categories = categories.clone();
    }
    if let Some(priority_profile) = &input.priority_profile {
        config.priority_profile = priority_profile.clone();
    }
    if let Some(grace) = input.incomplete_grace_minutes {
        config.incomplete_grace_minutes = grace;
    } else if config.client_type == ClientType::Debrid {
        config.incomplete_grace_minutes = 1440;
    }
    if let Some(directory) = &input.download_directory {
        config.download_directory = nonempty(Some(directory));
    }
    if let Some(settings) = &input.connection_settings {
        config.connection_settings = settings.clone();
    }
    if let Some(remove_completed) = input.remove_completed {
        config.remove_completed = remove_completed;
    }
    if let Some(external) = &input.external_torrents {
        config.external_torrents = external.trim().to_ascii_lowercase();
    }
    Ok(config)
}

fn now_seconds(downloads: &Downloads) -> UtcSeconds {
    UtcSeconds::new(downloads.now())
}

fn runtime_clients(downloads: &Downloads) -> Vec<ClientConfig> {
    let env = downloads
        .config
        .current()
        .env_with_prefix("DOWNLOAD_CLIENT_");
    let mut indices: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (key, value) in env {
        let Some(rest) = key.strip_prefix("DOWNLOAD_CLIENT_") else {
            continue;
        };
        let Some((index, field)) = rest.split_once('_') else {
            continue;
        };
        indices
            .entry(index.to_owned())
            .or_default()
            .insert(field.to_owned(), value);
    }
    let mut clients = Vec::new();
    for (index, fields) in indices {
        let Some(name) = fields.get("NAME").cloned() else {
            continue;
        };
        let Some(type_raw) = fields.get("TYPE") else {
            tracing::warn!("Ignoring download client {index}: TYPE missing");
            continue;
        };
        let Ok(client_type) = ClientType::from_str(type_raw) else {
            tracing::warn!("Ignoring download client {index}: invalid TYPE {type_raw:?}");
            continue;
        };
        let parse_bool = |key: &str, default: bool| -> bool {
            fields.get(key).map_or(default, |raw| {
                matches!(
                    raw.trim().to_ascii_lowercase().as_str(),
                    "true" | "1" | "yes" | "on"
                )
            })
        };
        let parse_int = |key: &str| -> Option<i32> {
            fields.get(key).and_then(|raw| raw.trim().parse::<i32>().ok())
        };
        let mut connection_settings = serde_json::Map::new();
        for (env_key, setting_key) in [
            ("PROVIDER", "provider"),
            ("WATCH_FOLDER", "watch_folder"),
            ("COMPLETED_FOLDER", "completed_folder"),
        ] {
            if let Some(value) = fields.get(env_key)
                && !value.is_empty()
            {
                connection_settings.insert(setting_key.to_owned(), json!(value));
            }
        }
        let web_ui_url = fields
            .get("WEB_UI_URL")
            .filter(|url| valid_web_ui_url(url))
            .cloned();
        if let Some(url) = fields.get("WEB_UI_URL")
            && web_ui_url.is_none()
        {
            tracing::warn!(
                "Ignoring DOWNLOAD_CLIENT_{index}_WEB_UI_URL {url:?}: expected an http:// or https:// address"
            );
        }
        let external = fields
            .get("EXTERNAL_TORRENTS")
            .map(|raw| raw.trim().to_ascii_lowercase())
            .filter(|raw| EXTERNAL_MODES.contains(&raw.as_str()))
            .unwrap_or_else(|| "auto".to_owned());
        clients.push(ClientConfig {
            id: format!("{RUNTIME_CLIENT_PREFIX}{name}"),
            name,
            client_type,
            enabled: parse_bool("ENABLED", true),
            priority: parse_int("PRIORITY").unwrap_or(10),
            host: fields.get("HOST").cloned().filter(|v| !v.is_empty()),
            port: parse_int("PORT"),
            use_ssl: parse_bool("USE_SSL", false),
            url_base: fields.get("URL_BASE").cloned().filter(|v| !v.is_empty()),
            web_ui_url,
            username: fields.get("USERNAME").cloned().filter(|v| !v.is_empty()),
            password: fields.get("PASSWORD").cloned().filter(|v| !v.is_empty()),
            api_key: fields.get("API_KEY").cloned().filter(|v| !v.is_empty()),
            category: fields
                .get("CATEGORY")
                .cloned()
                .filter(|v| !v.is_empty()),
            categories: json!({}),
            priority_profile: json!({}),
            incomplete_grace_minutes: if client_type == ClientType::Debrid {
                1440
            } else {
                60
            },
            download_directory: fields
                .get("DOWNLOAD_DIRECTORY")
                .cloned()
                .filter(|v| !v.is_empty()),
            connection_settings: Value::Object(connection_settings),
            remove_completed: false,
            external_torrents: external,
            updated_by_id: None,
            inserted_at: None,
            updated_at: None,
            runtime: true,
        });
    }
    clients
}

impl Downloads {
    /// `Settings.list_download_client_configs/1`: database rows merged with
    /// environment-declared clients (a DB row shadows same-named env entry).
    pub async fn list_client_configs(&self) -> Result<Vec<ClientConfig>, DownloadsError> {
        let rows = download_client_configs::Entity::find()
            .order_by_desc(download_client_configs::Column::Enabled)
            .order_by_asc(download_client_configs::Column::Priority)
            .order_by_asc(download_client_configs::Column::Name)
            .all(self.db.conn())
            .await?;
        let mut configs: Vec<ClientConfig> = rows
            .into_iter()
            .filter_map(|row| match ClientConfig::try_from(row) {
                Ok(config) => Some(config),
                Err(error) => {
                    tracing::warn!(%error, "Ignoring unusable download client row");
                    None
                }
            })
            .collect();
        let existing: std::collections::HashSet<String> =
            configs.iter().map(|c| c.name.clone()).collect();
        for runtime in runtime_clients(self) {
            if !existing.contains(&runtime.name) {
                configs.push(runtime);
            }
        }
        Ok(configs)
    }

    /// `Settings.get_download_client_config!/2`; runtime ids are
    /// `runtime::download_client::<name>`.
    pub async fn get_client_config(&self, id: &str) -> Result<ClientConfig, DownloadsError> {
        if let Some(name) = id.strip_prefix(RUNTIME_CLIENT_PREFIX) {
            return self
                .list_client_configs()
                .await?
                .into_iter()
                .find(|c| c.runtime && c.name == name)
                .ok_or_else(|| DownloadsError::not_found("Download client"));
        }
        let uuid = parse_uuid_id(id)
            .ok_or_else(|| DownloadsError::invalid("Invalid download client ID"))?;
        let row = download_client_configs::Entity::find_by_id(DbUuid(uuid))
            .one(self.db.conn())
            .await?
            .ok_or_else(|| DownloadsError::not_found("Download client"))?;
        ClientConfig::try_from(row)
    }

    /// An enabled client by name (Elixir `find_client_by_name/1`).
    pub async fn enabled_client_by_name(
        &self,
        name: &str,
    ) -> Result<Option<ClientConfig>, DownloadsError> {
        Ok(self
            .list_client_configs()
            .await?
            .into_iter()
            .find(|client| client.name == name && client.enabled))
    }

    async fn ensure_unique_name(
        &self,
        name: &str,
        except_id: Option<Uuid>,
    ) -> Result<(), DownloadsError> {
        let rows = download_client_configs::Entity::find()
            .filter(download_client_configs::Column::Name.eq(name))
            .all(self.db.conn())
            .await?;
        if rows
            .iter()
            .any(|row| except_id.is_none_or(|id| row.id.0 != id))
        {
            return Err(DownloadsError::conflict("name has already been taken"));
        }
        Ok(())
    }

    pub async fn create_client_config(
        &self,
        input: ClientConfigInput,
    ) -> Result<ClientConfig, DownloadsError> {
        let base = ClientConfig {
            id: String::new(),
            name: String::new(),
            client_type: ClientType::Qbittorrent,
            enabled: true,
            priority: 1,
            host: None,
            port: None,
            use_ssl: false,
            url_base: None,
            web_ui_url: None,
            username: None,
            password: None,
            api_key: None,
            category: None,
            categories: json!({}),
            priority_profile: json!({}),
            incomplete_grace_minutes: 60,
            download_directory: None,
            connection_settings: json!({}),
            remove_completed: false,
            external_torrents: "auto".to_owned(),
            updated_by_id: None,
            inserted_at: None,
            updated_at: None,
            runtime: false,
        };
        if input.client_type.is_none() {
            return Err(DownloadsError::invalid("type can't be blank"));
        }
        if input
            .name
            .as_deref()
            .is_none_or(|name| name.trim().is_empty())
        {
            return Err(DownloadsError::invalid("name can't be blank"));
        }
        let mut config = apply_input(base, &input)?;
        if config.client_type == ClientType::Debrid && input.incomplete_grace_minutes.is_none() {
            config.incomplete_grace_minutes = 1440;
        }
        validate_config(&config)?;
        self.ensure_unique_name(&config.name, None).await?;
        let now = now_seconds(self);
        let id = Uuid::new_v4();
        let active = download_client_configs::ActiveModel {
            id: Set(DbUuid(id)),
            name: Set(config.name.clone()),
            r#type: Set(config.client_type.as_str().to_owned()),
            enabled: Set(Some(config.enabled)),
            priority: Set(Some(config.priority)),
            host: Set(config.host.clone()),
            port: Set(config.port),
            use_ssl: Set(Some(config.use_ssl)),
            url_base: Set(config.url_base.clone()),
            username: Set(config.username.clone()),
            password: Set(config.password.clone()),
            api_key: Set(config.api_key.clone()),
            category: Set(config.category.clone()),
            download_directory: Set(config.download_directory.clone()),
            connection_settings: Set(Some(config.connection_settings.to_string())),
            updated_by_id: Set(config.updated_by_id.map(DbUuid)),
            inserted_at: Set(now),
            updated_at: Set(now),
            remove_completed: Set(Some(config.remove_completed)),
            categories: Set(Some(JsonMap(config.categories.clone()))),
            priority_profile: Set(Some(JsonMap(config.priority_profile.clone()))),
            incomplete_grace_minutes: Set(Some(config.incomplete_grace_minutes)),
            external_torrents: Set(config.external_torrents.clone()),
            web_ui_url: Set(config.web_ui_url.clone()),
        };
        let inserted = active.insert(self.db.conn()).await?;
        ClientConfig::try_from(inserted)
    }

    pub async fn update_client_config(
        &self,
        id: &str,
        input: ClientConfigInput,
    ) -> Result<ClientConfig, DownloadsError> {
        if id.starts_with(RUNTIME_CLIENT_PREFIX) {
            return Err(DownloadsError::invalid(
                "Cannot edit runtime-configured download client. This client is configured via environment variables and is read-only in the UI.",
            ));
        }
        let uuid = parse_uuid_id(id)
            .ok_or_else(|| DownloadsError::invalid("Invalid download client ID"))?;
        let row = download_client_configs::Entity::find_by_id(DbUuid(uuid))
            .one(self.db.conn())
            .await?
            .ok_or_else(|| DownloadsError::not_found("Download client"))?;
        let existing = ClientConfig::try_from(row.clone())?;
        let config = apply_input(existing, &input)?;
        validate_config(&config)?;
        self.ensure_unique_name(&config.name, Some(uuid)).await?;
        let now = now_seconds(self);
        let mut active = sea_orm::IntoActiveModel::into_active_model(row);
        active.name = Set(config.name.clone());
        active.r#type = Set(config.client_type.as_str().to_owned());
        active.enabled = Set(Some(config.enabled));
        active.priority = Set(Some(config.priority));
        active.host = Set(config.host.clone());
        active.port = Set(config.port);
        active.use_ssl = Set(Some(config.use_ssl));
        active.url_base = Set(config.url_base.clone());
        active.username = Set(config.username.clone());
        active.password = Set(config.password.clone());
        active.api_key = Set(config.api_key.clone());
        active.category = Set(config.category.clone());
        active.download_directory = Set(config.download_directory.clone());
        active.connection_settings = Set(Some(config.connection_settings.to_string()));
        active.remove_completed = Set(Some(config.remove_completed));
        active.categories = Set(Some(JsonMap(config.categories.clone())));
        active.priority_profile = Set(Some(JsonMap(config.priority_profile.clone())));
        active.incomplete_grace_minutes = Set(Some(config.incomplete_grace_minutes));
        active.external_torrents = Set(config.external_torrents.clone());
        active.web_ui_url = Set(config.web_ui_url.clone());
        active.updated_at = Set(now);
        let updated = active.update(self.db.conn()).await?;
        ClientConfig::try_from(updated)
    }

    pub async fn delete_client_config(&self, id: &str) -> Result<(), DownloadsError> {
        if id.starts_with(RUNTIME_CLIENT_PREFIX) {
            return Err(DownloadsError::invalid(
                "Cannot delete runtime-configured download client. This client is configured via environment variables and is read-only in the UI.",
            ));
        }
        let uuid = parse_uuid_id(id)
            .ok_or_else(|| DownloadsError::invalid("Invalid download client ID"))?;
        let result = download_client_configs::Entity::delete_by_id(DbUuid(uuid))
            .exec(self.db.conn())
            .await?;
        if result.rows_affected == 0 {
            return Err(DownloadsError::not_found("Download client"));
        }
        Ok(())
    }
}

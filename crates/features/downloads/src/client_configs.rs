//! Download client configuration CRUD and environment-declared runtime clients
//! (`Mydia.Settings.ServiceConfigs` download clients +
//! `Mydia.Config.Loader.DownloadClientEnv`).

use std::collections::BTreeSet;
use std::str::FromStr;

use mydia_config::ConfigValidator;
use mydia_db::types::{DbUuid, JsonMap, UtcSeconds};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    Set,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::entities::download_client_configs;
use crate::error::DownloadsError;
use crate::model::{ClientConfig, ClientConfigInput, ClientType, HealthResult, valid_web_ui_url};
use crate::service::Downloads;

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
            incomplete_grace_minutes: model.incomplete_grace_minutes.unwrap_or_else(|| {
                if client_type == ClientType::Debrid {
                    1440
                } else {
                    60
                }
            }),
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
            built_in: None,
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
        return Err(DownloadsError::invalid("connection_settings must be a map"));
    }
    Ok(())
}

/// `DownloadClientConfig.validate_remote_fetch_config/1`.
fn validate_remote_fetch(config: &ClientConfig) -> Result<(), DownloadsError> {
    let Some(remote_fetch) = config.connection_settings.get("remote_fetch") else {
        return Ok(());
    };
    let Some(map) = remote_fetch.as_object() else {
        return Err(DownloadsError::invalid(
            "remote_fetch.enabled must be a boolean",
        ));
    };
    match map.get("enabled") {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::Bool(false)) => return Ok(()),
        Some(Value::String(text)) if text == "false" => return Ok(()),
        Some(Value::Bool(true)) => {}
        Some(Value::String(text)) if text == "true" => {}
        _ => {
            return Err(DownloadsError::invalid(
                "remote_fetch.enabled must be a boolean",
            ));
        }
    }
    if !matches!(
        config.client_type,
        ClientType::Qbittorrent
            | ClientType::Transmission
            | ClientType::Rqbit
            | ClientType::Rtorrent
    ) {
        return Err(DownloadsError::invalid(
            "remote_fetch is only supported for qbittorrent, transmission, rqbit, rtorrent clients",
        ));
    }
    let required = |field: &str| {
        map.get(field)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| DownloadsError::invalid(format!("remote_fetch.{field} can't be blank")))
    };
    required("host")?;
    required("username")?;
    match map.get("auth_method").and_then(Value::as_str) {
        Some("password") => {
            required("password")?;
        }
        Some("ssh_key") => {
            required("private_key")?;
        }
        Some(other) => {
            return Err(DownloadsError::invalid(format!(
                "remote_fetch.auth_method must be one of: password, ssh_key (got {other:?})"
            )));
        }
        None => {
            return Err(DownloadsError::invalid(
                "remote_fetch.auth_method must be one of: password, ssh_key (got nil)",
            ));
        }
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
        return Err(DownloadsError::invalid("priority must be greater than 0"));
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
    validate_remote_fetch(config)?;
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
            if config.host.as_deref().is_none_or(|v| v.trim().is_empty()) {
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

/// `%DownloadClientConfig{}`: what a new client starts from.
fn blank_config() -> ClientConfig {
    ClientConfig {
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
        built_in: None,
    }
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

fn yaml_client_value<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    map.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

fn yaml_client_string(map: &Map<String, Value>, key: &str) -> Result<Option<String>, &'static str> {
    match yaml_client_value(map, key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
        Some(_) => Err("is invalid"),
    }
}

fn yaml_client_bool(map: &Map<String, Value>, key: &str) -> Result<Option<bool>, &'static str> {
    match yaml_client_value(map, key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(Value::String(s)) => match s.trim() {
            "true" | "1" => Ok(Some(true)),
            "false" | "0" => Ok(Some(false)),
            _ => Err("is invalid"),
        },
        Some(_) => Err("is invalid"),
    }
}

fn yaml_client_int(map: &Map<String, Value>, key: &str) -> Result<Option<i32>, &'static str> {
    match yaml_client_value(map, key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => match n.as_i64().and_then(|v| i32::try_from(v).ok()) {
            Some(value) => Ok(Some(value)),
            None => Err("is invalid"),
        },
        Some(Value::String(s)) => s.trim().parse::<i32>().map(Some).map_err(|_| "is invalid"),
        Some(_) => Err("is invalid"),
    }
}

fn yaml_client_connection_settings(map: &Map<String, Value>) -> Result<Value, &'static str> {
    match yaml_client_value(map, "connection_settings") {
        None | Some(Value::Null) => Ok(json!({})),
        Some(Value::Object(obj)) => {
            let mut out = Map::new();
            for (k, v) in obj {
                out.insert(k.to_ascii_lowercase(), v.clone());
            }
            Ok(Value::Object(out))
        }
        Some(_) => Err("is invalid"),
    }
}

fn yaml_client_external(map: &Map<String, Value>) -> Result<Option<String>, &'static str> {
    match yaml_client_value(map, "external_torrents") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let normalized = s.trim().to_ascii_lowercase();
            if normalized.is_empty() {
                Ok(None)
            } else {
                Ok(Some(normalized))
            }
        }
        Some(_) => Err("is invalid"),
    }
}

fn take_client_field<T>(
    errors: &mut Vec<ClientFieldError>,
    field: &'static str,
    parsed: Result<Option<T>, &'static str>,
) -> Option<T> {
    match parsed {
        Ok(value) => value,
        Err(message) => {
            errors.push((field, message.to_owned()));
            None
        }
    }
}

/// One schema field and the changeset message it failed with.
type ClientFieldError = (&'static str, String);

/// The raw fields of one YAML/env download client before the config-schema
/// cast (`Mydia.Config.Schema.DownloadClientChangeset`).
struct RawClient {
    name: Option<String>,
    kind: Option<String>,
    enabled: Option<bool>,
    priority: Option<i32>,
    host: Option<String>,
    port: Option<i32>,
    use_ssl: Option<bool>,
    url_base: Option<String>,
    web_ui_url: Option<String>,
    username: Option<String>,
    password: Option<String>,
    api_key: Option<String>,
    category: Option<String>,
    download_directory: Option<String>,
    connection_settings: Value,
    external_torrents: Option<String>,
}

fn ensure_client_error(errors: &mut Vec<ClientFieldError>, field: &'static str, message: &str) {
    if !errors.iter().any(|(existing, _)| *existing == field) {
        errors.push((field, message.to_owned()));
    }
}

/// Casts and validates one declared download client like
/// `Mydia.Config.Schema.DownloadClientChangeset.changeset/2`. Collects every
/// field error.
fn cast_declared_client(
    raw: RawClient,
    errors: &mut Vec<ClientFieldError>,
) -> Option<ClientConfig> {
    let RawClient {
        name,
        kind,
        enabled,
        priority,
        host,
        port,
        use_ssl,
        url_base,
        web_ui_url,
        username,
        password,
        api_key,
        category,
        download_directory,
        connection_settings,
        external_torrents,
    } = raw;

    let name = name
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    if name.is_none() {
        ensure_client_error(errors, "name", "can't be blank");
    }

    let client_type =
        if let Some(raw_type) = kind.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            if let Ok(client_type) = ClientType::from_str(raw_type) {
                Some(client_type)
            } else {
                ensure_client_error(errors, "type", "is invalid");
                None
            }
        } else {
            ensure_client_error(errors, "type", "can't be blank");
            None
        };

    let priority = priority.unwrap_or(1);
    if priority <= 0 {
        ensure_client_error(errors, "priority", "must be greater than 0");
    }
    if let Some(value) = port {
        if value <= 0 {
            ensure_client_error(errors, "port", "must be greater than 0");
        } else if value >= 65_536 {
            ensure_client_error(errors, "port", "must be less than 65536");
        }
    }

    match client_type {
        Some(ClientType::Debrid) => {
            if api_key
                .as_deref()
                .is_none_or(|value| value.trim().is_empty())
            {
                ensure_client_error(errors, "api_key", "can't be blank");
            }
            let provider = connection_settings.get("provider").and_then(Value::as_str);
            if provider.is_none_or(|value| !DEBRID_PROVIDERS.contains(&value)) {
                errors.push((
                    "connection_settings",
                    format!(
                        "must include provider (one of: {})",
                        DEBRID_PROVIDERS.join(", ")
                    ),
                ));
            }
        }
        Some(ClientType::Blackhole) => {}
        _ => {
            if host.as_deref().is_none_or(|value| value.trim().is_empty()) {
                ensure_client_error(errors, "host", "can't be blank");
            }
            if port.is_none() {
                ensure_client_error(errors, "port", "can't be blank");
            }
        }
    }

    let external_torrents = match external_torrents {
        None => "auto".to_owned(),
        Some(raw_mode) => {
            let normalized = raw_mode.trim().to_ascii_lowercase();
            if EXTERNAL_MODES.contains(&normalized.as_str()) {
                normalized
            } else {
                ensure_client_error(errors, "external_torrents", "is invalid");
                "auto".to_owned()
            }
        }
    };
    if external_torrents == "category_only"
        && client_type.is_none_or(|client_type| !client_type.category_capable())
    {
        let type_name = client_type.map_or("", ClientType::as_str);
        errors.push((
            "external_torrents",
            format!(
                "category_only is not supported for {type_name} clients, which do not report categories (supported: qbittorrent, transmission)"
            ),
        ));
    }

    if !errors.is_empty() {
        return None;
    }
    let name = name?;
    let client_type = client_type?;

    Some(ClientConfig {
        id: format!("{RUNTIME_CLIENT_PREFIX}{name}"),
        name,
        client_type,
        enabled: enabled.unwrap_or(true),
        priority,
        host: host.filter(|value| !value.trim().is_empty()),
        port,
        use_ssl: use_ssl.unwrap_or(false),
        url_base: url_base.filter(|value| !value.trim().is_empty()),
        web_ui_url: web_ui_url.filter(|value| !value.trim().is_empty()),
        username: username.filter(|value| !value.trim().is_empty()),
        password: password.filter(|value| !value.trim().is_empty()),
        api_key: api_key.filter(|value| !value.trim().is_empty()),
        category: category.filter(|value| !value.trim().is_empty()),
        categories: json!({}),
        priority_profile: json!({}),
        incomplete_grace_minutes: if client_type == ClientType::Debrid {
            1440
        } else {
            60
        },
        download_directory: download_directory.filter(|value| !value.trim().is_empty()),
        connection_settings,
        remove_completed: false,
        external_torrents,
        updated_by_id: None,
        inserted_at: None,
        updated_at: None,
        runtime: true,
        built_in: None,
    })
}

/// `download_clients:` YAML entries, run through the same schema cast.
fn yaml_clients(config: &mydia_config::Config, errors: &mut Vec<String>) -> Vec<ClientConfig> {
    let Some(raw_value) = config.yaml_raw("download_clients") else {
        return Vec::new();
    };
    let source = format!("YAML file {}", config.config_file().display());
    let Value::Array(items) = raw_value else {
        errors.push(format!("`download_clients` in {source}: is invalid"));
        return Vec::new();
    };
    let mut clients = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let entry_key = format!("download_clients[{index}]");
        let Value::Object(map) = item else {
            errors.push(format!("`{entry_key}` in {source}: must be a map"));
            continue;
        };
        let mut field_errors: Vec<ClientFieldError> = Vec::new();
        let connection_settings = match yaml_client_connection_settings(map) {
            Ok(settings) => settings,
            Err(message) => {
                field_errors.push(("connection_settings", message.to_owned()));
                json!({})
            }
        };
        let raw = RawClient {
            name: take_client_field(&mut field_errors, "name", yaml_client_string(map, "name")),
            kind: take_client_field(&mut field_errors, "type", yaml_client_string(map, "type")),
            enabled: take_client_field(
                &mut field_errors,
                "enabled",
                yaml_client_bool(map, "enabled"),
            ),
            priority: take_client_field(
                &mut field_errors,
                "priority",
                yaml_client_int(map, "priority"),
            ),
            host: take_client_field(&mut field_errors, "host", yaml_client_string(map, "host")),
            port: take_client_field(&mut field_errors, "port", yaml_client_int(map, "port")),
            use_ssl: take_client_field(
                &mut field_errors,
                "use_ssl",
                yaml_client_bool(map, "use_ssl"),
            ),
            url_base: take_client_field(
                &mut field_errors,
                "url_base",
                yaml_client_string(map, "url_base"),
            ),
            web_ui_url: take_client_field(
                &mut field_errors,
                "web_ui_url",
                yaml_client_string(map, "web_ui_url"),
            ),
            username: take_client_field(
                &mut field_errors,
                "username",
                yaml_client_string(map, "username"),
            ),
            password: take_client_field(
                &mut field_errors,
                "password",
                yaml_client_string(map, "password"),
            ),
            api_key: take_client_field(
                &mut field_errors,
                "api_key",
                yaml_client_string(map, "api_key"),
            ),
            category: take_client_field(
                &mut field_errors,
                "category",
                yaml_client_string(map, "category"),
            ),
            download_directory: take_client_field(
                &mut field_errors,
                "download_directory",
                yaml_client_string(map, "download_directory"),
            ),
            connection_settings,
            external_torrents: take_client_field(
                &mut field_errors,
                "external_torrents",
                yaml_client_external(map),
            ),
        };
        match cast_declared_client(raw, &mut field_errors) {
            Some(client) if field_errors.is_empty() => clients.push(client),
            _ => {
                for (field, message) in field_errors {
                    errors.push(format!("`{entry_key}.{field}` in {source}: {message}"));
                }
            }
        }
    }
    clients
}

fn env_client_key(index: &str, field: &str) -> String {
    let suffix = match field {
        "connection_settings" => "PROVIDER",
        "name" => "NAME",
        "type" => "TYPE",
        "enabled" => "ENABLED",
        "priority" => "PRIORITY",
        "host" => "HOST",
        "port" => "PORT",
        "use_ssl" => "USE_SSL",
        "url_base" => "URL_BASE",
        "web_ui_url" => "WEB_UI_URL",
        "username" => "USERNAME",
        "password" => "PASSWORD",
        "api_key" => "API_KEY",
        "category" => "CATEGORY",
        "download_directory" => "DOWNLOAD_DIRECTORY",
        "external_torrents" => "EXTERNAL_TORRENTS",
        other => return format!("DOWNLOAD_CLIENT_{index}_{}", other.to_ascii_uppercase()),
    };
    format!("DOWNLOAD_CLIENT_{index}_{suffix}")
}

/// `DOWNLOAD_CLIENT_<N>_*` declarations, run through the same schema cast.
fn env_clients(config: &mydia_config::Config, errors: &mut Vec<String>) -> Vec<ClientConfig> {
    let env = config.env_with_prefix("DOWNLOAD_CLIENT_");
    let mut indices = BTreeSet::<String>::new();
    for key in env.keys() {
        if let Some(rest) = key.strip_prefix("DOWNLOAD_CLIENT_")
            && let Some(index) = rest.strip_suffix("_NAME")
            && !index.is_empty()
        {
            indices.insert(index.to_owned());
        }
    }
    let source = "the environment";
    let mut clients = Vec::new();
    for index in indices {
        let field = |suffix: &str| {
            env.get(&format!("DOWNLOAD_CLIENT_{index}_{suffix}"))
                .filter(|value| !value.is_empty())
                .cloned()
        };
        let name = field("NAME");
        let kind = field("TYPE");
        let enabled = field("ENABLED").and_then(|value| match value.as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        });
        let priority = field("PRIORITY").and_then(|value| value.parse::<i32>().ok());
        let host = field("HOST");
        let port = field("PORT").and_then(|value| value.parse::<i32>().ok());
        let use_ssl = field("USE_SSL").and_then(|value| match value.as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        });
        let url_base = field("URL_BASE");
        let web_ui_url = field("WEB_UI_URL").and_then(|url| {
            if valid_web_ui_url(&url) {
                Some(url)
            } else {
                tracing::warn!(
                    "Ignoring DOWNLOAD_CLIENT_{index}_WEB_UI_URL {url:?}: expected an http:// or https:// address"
                );
                None
            }
        });
        let username = field("USERNAME");
        let password = field("PASSWORD");
        let api_key = field("API_KEY");
        let category = field("CATEGORY");
        let download_directory = field("DOWNLOAD_DIRECTORY");
        let external_torrents =
            field("EXTERNAL_TORRENTS").map(|raw| raw.trim().to_ascii_lowercase());
        let mut connection_settings = Map::new();
        for (env_key, setting_key) in [
            ("PROVIDER", "provider"),
            ("WATCH_FOLDER", "watch_folder"),
            ("COMPLETED_FOLDER", "completed_folder"),
        ] {
            if let Some(value) = field(env_key) {
                connection_settings.insert(setting_key.to_owned(), Value::String(value));
            }
        }
        let has_settings = !connection_settings.is_empty();
        let provided = name.is_some()
            || kind.is_some()
            || enabled.is_some()
            || priority.is_some()
            || host.is_some()
            || port.is_some()
            || use_ssl.is_some()
            || url_base.is_some()
            || web_ui_url.is_some()
            || username.is_some()
            || password.is_some()
            || api_key.is_some()
            || category.is_some()
            || download_directory.is_some()
            || external_torrents.is_some()
            || has_settings;
        if !provided {
            continue;
        }
        let mut field_errors: Vec<ClientFieldError> = Vec::new();
        let raw = RawClient {
            name,
            kind,
            enabled,
            priority,
            host,
            port,
            use_ssl,
            url_base,
            web_ui_url,
            username,
            password,
            api_key,
            category,
            download_directory,
            connection_settings: Value::Object(connection_settings),
            external_torrents,
        };
        match cast_declared_client(raw, &mut field_errors) {
            Some(client) if field_errors.is_empty() => clients.push(client),
            _ => {
                for (field, message) in field_errors {
                    errors.push(format!(
                        "`{}` in {source}: {message}",
                        env_client_key(&index, field)
                    ));
                }
            }
        }
    }
    clients
}

fn declared_clients(
    config: &mydia_config::Config,
) -> Result<Vec<ClientConfig>, mydia_config::ConfigError> {
    let mut errors = Vec::new();
    let mut clients = yaml_clients(config, &mut errors);
    clients.extend(env_clients(config, &mut errors));
    if errors.is_empty() {
        Ok(clients)
    } else {
        Err(mydia_config::ConfigError::Section {
            section: "download_clients".to_owned(),
            message: errors.join("; "),
        })
    }
}

/// Validates the YAML `download_clients:` list and `DOWNLOAD_CLIENT_<N>_*`
/// declarations like `Mydia.Config.Schema.DownloadClientChangeset`, refusing
/// config load on the changeset errors.
pub fn validate_declared_download_clients(
    config: &mydia_config::Config,
) -> Result<(), mydia_config::ConfigError> {
    declared_clients(config).map(|_| ())
}

/// The configuration validators this slice contributes to boot and config
/// reload.
pub fn config_validators() -> Vec<ConfigValidator> {
    vec![validate_declared_download_clients]
}

/// Parse `download_clients:` YAML entries and `DOWNLOAD_CLIENT_<N>_*`
/// environment declarations, YAML first as Elixir's list merge appends env
/// entries after YAML. Invalid entries are errors; config load already
/// validated them.
fn runtime_clients(downloads: &Downloads) -> Result<Vec<ClientConfig>, mydia_config::ConfigError> {
    declared_clients(&downloads.config.current())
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
        let runtime_clients =
            runtime_clients(self).map_err(|error| DownloadsError::invalid(error.to_string()))?;
        // The managed client comes last, as Elixir appends it.
        for runtime in runtime_clients
            .into_iter()
            .chain(self.built_in.client_config())
        {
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
        let base = blank_config();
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

    /// The client form's Test Connection button: probes the values in the
    /// form, saved or not. With an `id` the stored client fills in what the
    /// form leaves out, such as a password it does not show.
    pub async fn test_client_input(
        &self,
        id: Option<&str>,
        input: &ClientConfigInput,
    ) -> Result<HealthResult, DownloadsError> {
        let base = match id {
            Some(id) => self.get_client_config(id).await?,
            None => blank_config(),
        };
        let config = apply_input(base, input)?;
        Ok(self.perform_health_check(&config).await)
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

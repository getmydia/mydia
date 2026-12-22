//! The Elixir `/api/v1/config` API (`MydiaWeb.Api.ConfigController`), with
//! its exact response shapes. Admins only. Only registered keys are listed
//! or written; `cardigann.engine` is registered by `indexers` and treated
//! like any other key. `remote_access.relay_urls` (registered by
//! `remote_access`) is written like any key; the running p2p node restarts on
//! the `settings.config_reloaded` event.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, SecondsFormat, Utc};
use mydia_config::{SettingDef, Source};
use mydia_http::auth::AdminUser;
use mydia_http::{ApiError, AppState};
use serde::Serialize;
use serde_json::{Map, Value, json};
use utoipa::{OpenApi, ToSchema};

use crate::SettingsError;
use crate::general::{Settings, StoredRow};

const ENV_UPDATE: &str = "Cannot update setting controlled by environment variable. \
                          Remove the environment variable to allow UI/API configuration.";
const ENV_DELETE: &str = "Cannot delete setting controlled by environment variable. \
                          Remove the environment variable to allow UI/API configuration.";

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/config", get(index))
        .route("/api/v1/config/test-connection", post(test_connection))
        .route("/api/v1/config/{key}", get(show).put(update).delete(delete))
}

#[derive(OpenApi)]
#[openapi(
    paths(index, show, update, delete, test_connection),
    components(schemas(LegacyUpdateRequest)),
    tags((name = "config", description = "Elixir configuration API"))
)]
pub(crate) struct Doc;

/// `PUT /api/v1/config/{key}` body.
#[derive(Serialize, ToSchema)]
pub(crate) struct LegacyUpdateRequest {
    value: String,
    description: Option<String>,
}

fn timestamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Elixir `determine_category/1`: the key's section when it is one of these,
/// else `general`.
fn determine_category(key: &str) -> &'static str {
    const KNOWN: &[&str] = &[
        "server",
        "auth",
        "media",
        "downloads",
        "notifications",
        "general",
        "database",
        "logging",
        "oban",
        "remote_access",
        "cardigann",
        "tools",
    ];
    let section = key.split('.').next().unwrap_or("");
    KNOWN
        .iter()
        .find(|k| **k == section)
        .copied()
        .unwrap_or("general")
}

/// Elixir `serialize_value/1`: lists are comma-joined.
fn serialize_value(value: Option<Value>) -> Value {
    match value {
        Some(Value::Array(items)) => Value::String(
            items
                .iter()
                .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
                .collect::<Vec<_>>()
                .join(","),
        ),
        Some(v) => v,
        None => Value::Null,
    }
}

/// Keys never sent back whether or not a def registers them: Elixir's
/// `@secret_keys` (`Schema.Vpn.secret_fields`, which the `vpn` slice registers),
/// and the boot secrets, which Elixir returned in clear (masked here on
/// purpose).
const SECRET_KEYS: &[&str] = &[
    "vpn.openvpn_password",
    "vpn.wireguard_private_key",
    "server.secret_key_base",
    "server.guardian_secret_key",
];

/// Elixir `secret_key?/1`, extended to registered secret defs.
fn is_secret(key: &str, def: Option<&SettingDef>) -> bool {
    SECRET_KEYS.contains(&key) || def.is_some_and(|d| d.secret)
}

/// Elixir `value_fields/2`: a secret is never sent back.
fn value_fields(out: &mut Map<String, Value>, secret: bool, value: Option<Value>) {
    if secret {
        let set = value
            .as_ref()
            .is_some_and(|v| !v.is_null() && v.as_str() != Some(""));
        out.insert("value".into(), Value::Null);
        out.insert("secret".into(), Value::Bool(true));
        out.insert("set".into(), Value::Bool(set));
    } else {
        out.insert("value".into(), serialize_value(value));
    }
}

fn source_name(source: Source) -> &'static str {
    match source {
        Source::Env => "environment_variable",
        Source::Database => "database",
        Source::Yaml => "yaml",
        Source::Default => "default",
    }
}

/// Elixir `serialize_config_setting/1`.
fn serialize_row(row: &StoredRow, def: Option<&SettingDef>) -> Value {
    let secret = is_secret(&row.key, def);
    json!({
        "key": row.key,
        "value": if secret { None } else { row.value.clone() },
        "category": row.category,
        "description": row.description,
        "source": "database",
        "updated_at": timestamp(row.updated_at),
        "updated_by_id": row.updated_by_id,
    })
}

fn validation_failed(field: &str, message: impl Into<String>) -> Response {
    let mut details = Map::new();
    details.insert(field.to_owned(), json!([message.into()]));
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"error": "Validation failed", "details": details})),
    )
        .into_response()
}

/// Every registered setting that has a value, with its source, sorted by key.
#[utoipa::path(
    get,
    path = "/api/v1/config",
    operation_id = "settings_legacy_list",
    tag = "config",
    responses(
        (status = 200, description = "`{data: [{key, source, category, description, updated_at, value}]}`", body = Value),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn index(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<Value>, ApiError> {
    let settings = Settings::from_state(&state);
    let rows = settings.rows().await?;
    let mut defs: Vec<&SettingDef> = settings.registry().all().iter().collect();
    defs.sort_by_key(|d| d.key);
    let mut data = Vec::new();
    // Elixir flattens its runtime config, which direct-lookup keys are not in.
    for def in defs.into_iter().filter(|d| !d.direct_lookup) {
        let resolved = settings.resolve(def);
        if resolved.value.is_none() {
            continue;
        }
        let row = rows.iter().find(|r| r.key == def.key);
        let mut out = Map::new();
        out.insert("key".into(), json!(def.key));
        out.insert("source".into(), json!(source_name(resolved.source)));
        out.insert("category".into(), json!(row.map(|r| &r.category)));
        out.insert(
            "description".into(),
            json!(row.and_then(|r| r.description.as_ref())),
        );
        out.insert(
            "updated_at".into(),
            json!(row.map(|r| timestamp(r.updated_at))),
        );
        value_fields(&mut out, is_secret(def.key, Some(def)), resolved.value);
        data.push(Value::Object(out));
    }
    Ok(Json(json!({ "data": data })))
}

/// One setting by dotted key. Always 200; an unknown key has no value.
#[utoipa::path(
    get,
    path = "/api/v1/config/{key}",
    operation_id = "settings_legacy_show",
    tag = "config",
    params(("key" = String, Path, description = "Dotted setting key")),
    responses(
        (status = 200, description = "`{data: {key, source, default_value, category, description, updated_at, updated_by_id, value}}`", body = Value),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn show(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(key): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let settings = Settings::from_state(&state);
    let row = settings.row(&key).await?;
    let def = settings.registry().get(&key);
    let (source, value, default) = match def {
        // Elixir reads the value from its runtime config, which has no such
        // field, finds no schema default, and maps no variable to the key.
        Some(def) if def.direct_lookup => {
            let source = if row.is_some() {
                Source::Database
            } else {
                Source::Default
            };
            (source, None, None)
        }
        Some(def) => {
            let resolved = settings.resolve(def);
            (resolved.source, resolved.value, def.default_value())
        }
        None => match &row {
            Some(r) => (Source::Database, r.value.clone().map(Value::String), None),
            None => (Source::Default, None, None),
        },
    };
    let mut out = Map::new();
    out.insert("key".into(), json!(key));
    out.insert("source".into(), json!(source_name(source)));
    out.insert("default_value".into(), serialize_value(default));
    out.insert("category".into(), json!(determine_category(&key)));
    out.insert(
        "description".into(),
        json!(row.as_ref().and_then(|r| r.description.as_ref())),
    );
    out.insert(
        "updated_at".into(),
        json!(row.as_ref().map(|r| timestamp(r.updated_at))),
    );
    out.insert(
        "updated_by_id".into(),
        json!(row.as_ref().and_then(|r| r.updated_by_id)),
    );
    value_fields(&mut out, is_secret(&key, def), value);
    Ok(Json(json!({ "data": out })))
}

/// Ecto's `cast` + `validate_required` of `value` and `description` as
/// strings: `None` when valid, else the field's error.
fn param_errors(body: &Value) -> Option<(&'static str, &'static str)> {
    match body.get("value") {
        None | Some(Value::Null) => return Some(("value", "can't be blank")),
        Some(Value::String(s)) if s.trim().is_empty() => {
            return Some(("value", "can't be blank"));
        }
        Some(Value::String(_)) => {}
        Some(_) => return Some(("value", "is invalid")),
    }
    match body.get("description") {
        None | Some(Value::Null | Value::String(_)) => None,
        Some(_) => Some(("description", "is invalid")),
    }
}

/// Creates or updates the stored row of a registered key and reloads.
#[utoipa::path(
    put,
    path = "/api/v1/config/{key}",
    operation_id = "settings_legacy_update",
    tag = "config",
    params(("key" = String, Path, description = "Dotted setting key")),
    request_body = LegacyUpdateRequest,
    responses(
        (status = 200, description = "`{message, data}`", body = Value),
        (status = 403, description = "Set by an environment variable, or not an admin", body = Value),
        (status = 422, description = "`{error: \"Validation failed\", details}`", body = Value)
    )
)]
pub(crate) async fn update(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(key): Path<String>,
    body: Option<Json<Value>>,
) -> Result<Response, ApiError> {
    let body = body.map_or(Value::Object(Map::new()), |Json(b)| b);
    if let Some((field, message)) = param_errors(&body) {
        return Ok(validation_failed(field, message));
    }
    let settings = Settings::from_state(&state);
    if settings
        .registry()
        .get(&key)
        .and_then(|d| settings.env_controlled(d))
        .is_some()
    {
        return Ok((StatusCode::FORBIDDEN, Json(json!({"error": ENV_UPDATE}))).into_response());
    }
    let value = body["value"].as_str().unwrap_or_default();
    let description = body
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let result = settings
        .put_legacy(&key, value, description, determine_category(&key))
        .await;
    match result {
        Ok((created, row)) => {
            let message = if created {
                "Configuration setting created successfully"
            } else {
                "Configuration setting updated successfully"
            };
            let data = serialize_row(&row, settings.registry().get(&key));
            Ok(Json(json!({"message": message, "data": data})).into_response())
        }
        Err(SettingsError::UnknownKey { .. } | SettingsError::ReadOnly { .. }) => {
            Ok(validation_failed("key", "is not a known configuration key"))
        }
        Err(SettingsError::InvalidValue { reason, .. }) => Ok(validation_failed("value", reason)),
        Err(SettingsError::EnvControlled { .. }) => {
            Ok((StatusCode::FORBIDDEN, Json(json!({"error": ENV_UPDATE}))).into_response())
        }
        Err(other) => Err(other.into()),
    }
}

/// Removes the stored row of a registered key; the response carries the
/// value after the reload (Elixir sent the value from before it).
#[utoipa::path(
    delete,
    path = "/api/v1/config/{key}",
    operation_id = "settings_legacy_delete",
    tag = "config",
    params(("key" = String, Path, description = "Dotted setting key")),
    responses(
        (status = 200, description = "`{message, key, new_value, new_source}`", body = Value),
        (status = 403, description = "Set by an environment variable, or not an admin", body = Value),
        (status = 404, description = "No stored row", body = Value),
        (status = 422, description = "The fallback would violate the setting's rule", body = Value)
    )
)]
pub(crate) async fn delete(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(key): Path<String>,
) -> Result<Response, ApiError> {
    let settings = Settings::from_state(&state);
    match settings.delete_override(&key).await {
        Ok(resolved) => {
            let def = settings.registry().get(&key);
            // A direct-lookup key has no runtime value in Elixir to fall back to.
            let new_value = if is_secret(&key, def) || def.is_some_and(|d| d.direct_lookup) {
                Value::Null
            } else {
                serialize_value(resolved.value)
            };
            Ok(Json(json!({
                "message": "Database override removed, setting will use YAML config or default",
                "key": key,
                "new_value": new_value,
                "new_source": "yaml_or_default",
            }))
            .into_response())
        }
        Err(SettingsError::EnvControlled { .. }) => {
            Ok((StatusCode::FORBIDDEN, Json(json!({"error": ENV_DELETE}))).into_response())
        }
        Err(SettingsError::NoOverride) => Ok((
            StatusCode::NOT_FOUND,
            Json(json!({"error": "No database override exists for this setting"})),
        )
            .into_response()),
        Err(SettingsError::InvalidValue { reason, .. }) => Ok(validation_failed("value", reason)),
        Err(other) => Err(other.into()),
    }
}

/// Not implemented, as in Elixir.
#[utoipa::path(
    post,
    path = "/api/v1/config/test-connection",
    operation_id = "settings_legacy_test_connection",
    tag = "config",
    responses(
        (status = 501, description = "`{error, hint}`", body = Value),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn test_connection(_admin: AdminUser) -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({
            "error": "Connection testing not yet implemented",
            "hint": "Use /api/v1/downloads/clients/:id/test or /api/v1/indexers/:id/test instead",
        })),
    )
        .into_response()
}

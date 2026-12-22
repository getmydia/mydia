//! REST under `/api/v1/settings` (admins only): the general settings page
//! (`GET /general`, `PUT /general/{key}`) and invalid stored rows
//! (`DELETE /invalid/{id}`). Thin: everything goes through [`Settings`].

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get};
use axum::{Json, Router};
use mydia_config::{Resolved, SettingDef, SettingKind, Source};
use mydia_http::auth::{AdminUser, AtLeast};
use mydia_http::{ApiError, AppState};
use mydia_streaming::hls::hwaccel::{Backend, Codec, HwAccel};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::general::{InvalidRow, Settings};

/// What a secret setting's value is shown as when one is set.
pub(crate) const MASK: &str = "••••••••";

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/general", get(general))
        .route("/general/{key}", get(show).put(update))
        .route("/invalid/{id}", delete(delete_invalid))
}

#[derive(OpenApi)]
#[openapi(
    paths(general, show, update, delete_invalid),
    components(schemas(
        GeneralSettings,
        HwaccelBody,
        CategoryBody,
        SettingRow,
        KindBody,
        SourceBody,
        InvalidRowBody,
        UpdateRequest,
        ErrorBody,
        ErrorDetail
    )),
    tags((name = "settings", description = "Server settings"))
)]
pub(crate) struct Doc;

/// The kernel error shape, for the `OpenAPI` document.
#[derive(Serialize, ToSchema)]
#[schema(as = SettingsErrorBody)]
pub(crate) struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Serialize, ToSchema)]
#[schema(as = SettingsErrorDetail)]
pub(crate) struct ErrorDetail {
    code: String,
    message: String,
}

/// How a setting is edited.
#[derive(Serialize, ToSchema, Clone, Copy)]
#[schema(as = SettingKind)]
#[serde(rename_all = "lowercase")]
pub(crate) enum KindBody {
    Bool,
    Int,
    String,
    List,
    Select,
}

/// Where a value came from (Elixir's names).
#[derive(Serialize, ToSchema, Clone, Copy)]
#[schema(as = SettingSource)]
pub(crate) enum SourceBody {
    #[serde(rename = "environment_variable")]
    Env,
    #[serde(rename = "database")]
    Database,
    #[serde(rename = "yaml")]
    Yaml,
    #[serde(rename = "default")]
    Default,
}

impl From<Source> for SourceBody {
    fn from(s: Source) -> Self {
        match s {
            Source::Env => Self::Env,
            Source::Database => Self::Database,
            Source::Yaml => Self::Yaml,
            Source::Default => Self::Default,
        }
    }
}

/// One setting as the admin page shows it.
#[derive(Serialize, ToSchema)]
pub(crate) struct SettingRow {
    key: String,
    /// English label (an Elixir msgid).
    label: String,
    kind: KindBody,
    /// The allowed values of a `select`.
    #[serde(skip_serializing_if = "Option::is_none")]
    options: Option<Vec<String>>,
    /// The effective value (`null` when unset); a set secret is masked.
    value: Value,
    source: SourceBody,
    editable: bool,
    secret: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    placeholder: Option<String>,
}

impl SettingRow {
    fn new(def: &SettingDef, resolved: Resolved) -> Self {
        let (kind, options) = match def.kind {
            SettingKind::Bool | SettingKind::StrictBool => (KindBody::Bool, None),
            SettingKind::Int => (KindBody::Int, None),
            SettingKind::String => (KindBody::String, None),
            SettingKind::List => (KindBody::List, None),
            SettingKind::Select(o) | SettingKind::CaseFoldingSelect(o) => (
                KindBody::Select,
                Some(o.iter().map(|s| (*s).to_owned()).collect()),
            ),
        };
        let value = match resolved.value {
            Some(v) if def.secret => match &v {
                Value::String(s) if s.is_empty() => Value::Null,
                _ => Value::String(MASK.to_owned()),
            },
            // The proxy URL can hold a password.
            Some(Value::String(url)) if def.key == "proxy.url" && !url.trim().is_empty() => {
                Value::String(mydia_net::masked_proxy_url(&url).unwrap_or_else(|| MASK.to_owned()))
            }
            Some(v) => v,
            None => Value::Null,
        };
        Self {
            key: def.key.to_owned(),
            label: def.label.to_owned(),
            kind,
            options,
            value,
            source: resolved.source.into(),
            // Crash reporting's stored row wins over its variable, so it
            // stays editable while the variable is set.
            editable: def.editable && (def.db_over_env || resolved.source != Source::Env),
            secret: def.secret,
            placeholder: def.placeholder.map(str::to_owned),
        }
    }
}

/// A heading of the settings page and its rows.
#[derive(Serialize, ToSchema)]
#[schema(as = SettingsCategory)]
pub(crate) struct CategoryBody {
    /// The English heading (an Elixir msgid).
    name: String,
    rows: Vec<SettingRow>,
}

#[derive(Serialize, ToSchema)]
#[schema(as = InvalidSetting)]
pub(crate) struct InvalidRowBody {
    id: Uuid,
    key: String,
    reason: String,
}

impl From<InvalidRow> for InvalidRowBody {
    fn from(r: InvalidRow) -> Self {
        Self {
            id: r.id,
            key: r.key,
            reason: r.reason,
        }
    }
}

/// What the host's hardware can transcode (`Streaming.HardwareAccel.capabilities/0`),
/// for the Streaming section's "Hardware transcoding" row.
#[derive(Serialize, ToSchema)]
#[schema(as = HardwareTranscoding)]
pub(crate) struct HwaccelBody {
    /// The backend in use (`vaapi`); `null` is software transcoding.
    backend: Option<String>,
    /// The render device, when a backend is in use.
    device: Option<String>,
    /// ffprobe names of the codecs the device decodes.
    decode_profiles: Vec<String>,
    /// Why there is no backend.
    reason: Option<String>,
}

fn codec_name(codec: Codec) -> &'static str {
    match codec {
        Codec::H264 => "h264",
        Codec::Hevc => "hevc",
        Codec::Av1 => "av1",
        Codec::Vp9 => "vp9",
        Codec::Vp8 => "vp8",
        Codec::Mpeg2Video => "mpeg2video",
        Codec::Vc1 => "vc1",
    }
}

/// The general settings page.
#[derive(Serialize, ToSchema)]
pub(crate) struct GeneralSettings {
    categories: Vec<CategoryBody>,
    /// Stored rows of registered settings that cannot be used.
    invalid: Vec<InvalidRowBody>,
    /// Hardware transcoding support; absent when the streaming slice is not running.
    #[serde(skip_serializing_if = "Option::is_none")]
    hwaccel: Option<HwaccelBody>,
}

#[derive(Deserialize, ToSchema)]
#[schema(as = UpdateSettingRequest)]
pub(crate) struct UpdateRequest {
    /// The raw value, as Elixir stores it (`"true"`, `"42"`, `"a,b"`).
    value: String,
}

/// The display heading of a key's section. Elixir's page keys these by
/// English name (`AdminSettingsLive.Index`, `Labels.category/1`); `ui` is
/// the Language section's interface language.
fn display_category(key: &str) -> Option<&'static str> {
    Some(match key.split('.').next()? {
        "server" => "Server",
        "database" => "Database",
        "auth" => "Authentication",
        "media" => "Media",
        "downloads" => "Downloads",
        "streaming" => "Streaming",
        "crash_reporting" => "Crash Reporting",
        "feedback" => "Feedback",
        "update_check" => "Updates",
        "library" => "Library",
        "ui" | "metadata" => "Language",
        "proxy" => "Proxy",
        "vpn" => "VPN",
        "smart_space" => "Smart Space",
        "tools" => "Tools",
        _ => return None,
    })
}

/// Registered settings by category (headings sorted, as Elixir's map of
/// them renders; rows in registration order), and the invalid stored rows.
#[utoipa::path(
    get,
    path = "/general",
    operation_id = "settings_get_general",
    tag = "settings",
    responses(
        (status = 200, description = "Settings by category", body = GeneralSettings),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn general(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<GeneralSettings>, ApiError> {
    let settings = Settings::from_state(&state);
    let mut categories: Vec<CategoryBody> = Vec::new();
    for def in settings.registry().all() {
        let Some(name) = display_category(def.key) else {
            continue;
        };
        let row = SettingRow::new(def, settings.resolve(def));
        match categories.iter_mut().find(|c| c.name == name) {
            Some(c) => c.rows.push(row),
            None => categories.push(CategoryBody {
                name: name.to_owned(),
                rows: vec![row],
            }),
        }
    }
    categories.sort_by(|a, b| a.name.cmp(&b.name));
    let invalid = settings
        .invalid_rows()
        .await?
        .into_iter()
        .map(InvalidRowBody::from)
        .collect();
    let hwaccel = match state.services.get::<HwAccel>() {
        Some(hwaccel) => {
            let caps = hwaccel.capabilities().await;
            Some(HwaccelBody {
                backend: caps.backend.map(|b| match b {
                    Backend::Vaapi => "vaapi".to_owned(),
                }),
                device: caps.device,
                decode_profiles: caps
                    .decode_profiles
                    .into_iter()
                    .map(|c| codec_name(c).to_owned())
                    .collect(),
                reason: caps.reason,
            })
        }
        None => None,
    };
    Ok(Json(GeneralSettings {
        categories,
        invalid,
        hwaccel,
    }))
}

/// One setting, for the pages that edit keys the general page does not list
/// (the `FlareSolverr` dialog on the indexers page).
#[utoipa::path(
    get,
    path = "/general/{key}",
    operation_id = "settings_get_setting",
    tag = "settings",
    params(("key" = String, Path, description = "Dotted setting key")),
    responses(
        (status = 200, description = "The effective setting", body = SettingRow),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "Unknown key", body = ErrorBody)
    )
)]
pub(crate) async fn show(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(key): Path<String>,
) -> Result<Json<SettingRow>, ApiError> {
    let settings = Settings::from_state(&state);
    let def = settings.def(&key)?;
    Ok(Json(SettingRow::new(def, settings.resolve(def))))
}

/// Stores a setting and reloads the configuration. A value equal to the
/// current one changes nothing. Keys set by an environment variable (except
/// crash reporting, where the stored value wins) and read-only keys are 422.
#[utoipa::path(
    put,
    path = "/general/{key}",
    operation_id = "settings_update_general",
    tag = "settings",
    params(("key" = String, Path, description = "Dotted setting key")),
    request_body = UpdateRequest,
    responses(
        (status = 200, description = "The setting after the reload", body = SettingRow),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "Unknown, read-only or env-controlled key, or invalid value", body = ErrorBody)
    )
)]
pub(crate) async fn update(
    State(state): State<AppState>,
    AtLeast(admin): AdminUser,
    Path(key): Path<String>,
    Json(req): Json<UpdateRequest>,
) -> Result<Json<SettingRow>, ApiError> {
    let settings = Settings::from_state(&state);
    let resolved = settings
        .upsert(&key, &req.value, Some(admin.user_id))
        .await?;
    let def = settings.def(&key)?;
    Ok(Json(SettingRow::new(def, resolved)))
}

/// Deletes a stored row that the invalid list shows.
#[utoipa::path(
    delete,
    path = "/invalid/{id}",
    operation_id = "settings_delete_invalid_row",
    tag = "settings",
    params(("id" = Uuid, Path, description = "Row id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such invalid row", body = ErrorBody)
    )
)]
pub(crate) async fn delete_invalid(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    Settings::from_state(&state).delete_invalid(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

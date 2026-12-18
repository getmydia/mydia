//! API keys under `/api-keys`: the signed-in admin's own keys only.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use mydia_http::auth::{AdminUser, AtLeast};
use mydia_http::{ApiError, AppState};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{Auth, ErrorBody};
use crate::{AccountsError, ApiKeyInfo, ApiKeyState};

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum StateBody {
    Active,
    Revoked,
    Expired,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ScopeBody {
    /// The Library API (`admin` permission).
    Library,
    /// The player API (any other permissions).
    Player,
}

#[derive(Serialize, ToSchema)]
#[schema(as = ApiKey)]
pub(crate) struct ApiKeyBody {
    id: Uuid,
    name: String,
    /// `mydia_ak_` and the first 8 characters of the key.
    key_prefix: Option<String>,
    permissions: Vec<String>,
    state: StateBody,
    scope: ScopeBody,
    inserted_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
    expires_at: Option<DateTime<Utc>>,
}

impl From<ApiKeyInfo> for ApiKeyBody {
    fn from(key: ApiKeyInfo) -> Self {
        Self {
            scope: if key.is_library_scope() {
                ScopeBody::Library
            } else {
                ScopeBody::Player
            },
            state: match key.state {
                ApiKeyState::Active => StateBody::Active,
                ApiKeyState::Revoked => StateBody::Revoked,
                ApiKeyState::Expired => StateBody::Expired,
            },
            id: key.id,
            name: key.name,
            key_prefix: key.key_prefix,
            permissions: key.permissions,
            inserted_at: key.inserted_at,
            last_used_at: key.last_used_at,
            expires_at: key.expires_at,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub(crate) struct KeyList {
    keys: Vec<ApiKeyBody>,
    /// Whether the `LIBRARY_API_KEY` environment variable is set.
    env_library_key: bool,
}

/// Elixir's Library API key variable, read from the configured environment.
const LIBRARY_API_KEY: &str = "LIBRARY_API_KEY";

/// `fetch_optional_secret/2`: a blank value counts as unset.
fn env_key_set(value: Option<&str>) -> bool {
    value.is_some_and(|v| !v.trim().is_empty())
}

/// The signed-in admin's API keys, newest first.
#[utoipa::path(
    get,
    path = "/api-keys",
    operation_id = "accounts_list_api_keys",
    tag = "accounts",
    responses(
        (status = 200, description = "Own keys", body = KeyList),
        (status = 403, description = "Not an admin", body = ErrorBody)
    )
)]
pub(crate) async fn list(
    State(state): State<AppState>,
    AtLeast(admin): AdminUser,
    Auth(auth): Auth,
) -> Result<Json<KeyList>, ApiError> {
    let keys = auth.accounts().list_api_keys(admin.user_id).await?;
    Ok(Json(KeyList {
        keys: keys.into_iter().map(ApiKeyBody::from).collect(),
        env_library_key: env_key_set(
            state
                .config
                .current()
                .env_with_prefix(LIBRARY_API_KEY)
                .get(LIBRARY_API_KEY)
                .map(String::as_str),
        ),
    }))
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct CreateKeyRequest {
    /// 1 to 100 characters.
    name: String,
    /// `null` (never), 30, 90 or 365.
    expires_in_days: Option<u32>,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct CreatedKey {
    key: ApiKeyBody,
    /// The secret, shown once.
    plain_key: String,
}

/// Creates a Library API key for the signed-in admin.
#[utoipa::path(
    post,
    path = "/api-keys",
    operation_id = "accounts_create_api_key",
    tag = "accounts",
    request_body = CreateKeyRequest,
    responses(
        (status = 201, description = "Key created", body = CreatedKey),
        (status = 422, description = "Invalid name or expiry", body = ErrorBody),
    )
)]
pub(crate) async fn create(
    AtLeast(p): AdminUser,
    Auth(auth): Auth,
    Json(body): Json<CreateKeyRequest>,
) -> Result<(StatusCode, Json<CreatedKey>), ApiError> {
    let (key, plain_key) = auth
        .accounts()
        .create_api_key(p.user_id, &body.name, body.expires_in_days)
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(CreatedKey {
            key: key.into(),
            plain_key,
        }),
    ))
}

/// Elixir's flash for a key that is not in the caller's own list.
fn gone(err: AccountsError) -> ApiError {
    match err {
        AccountsError::NotFound => ApiError::not_found("That key no longer exists"),
        other => other.into(),
    }
}

/// Revokes one of the caller's keys; it stays listed as revoked.
#[utoipa::path(
    post,
    path = "/api-keys/{id}/revoke",
    operation_id = "accounts_revoke_api_key",
    tag = "accounts",
    params(("id" = Uuid, Path, description = "Key id")),
    responses(
        (status = 200, description = "The revoked key", body = ApiKeyBody),
        (status = 404, description = "Not the caller's key", body = ErrorBody),
    )
)]
pub(crate) async fn revoke(
    AtLeast(p): AdminUser,
    Auth(auth): Auth,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiKeyBody>, ApiError> {
    let key = auth
        .accounts()
        .revoke_api_key(p.user_id, id)
        .await
        .map_err(gone)?;
    Ok(Json(key.into()))
}

/// Deletes one of the caller's keys.
#[utoipa::path(
    delete,
    path = "/api-keys/{id}",
    operation_id = "accounts_delete_api_key",
    tag = "accounts",
    params(("id" = Uuid, Path, description = "Key id")),
    responses(
        (status = 204, description = "Key deleted"),
        (status = 404, description = "Not the caller's key", body = ErrorBody),
    )
)]
pub(crate) async fn delete(
    AtLeast(p): AdminUser,
    Auth(auth): Auth,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    auth.accounts()
        .delete_api_key(p.user_id, id)
        .await
        .map_err(gone)?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::env_key_set;

    #[test]
    fn blank_env_value_is_unset() {
        assert!(!env_key_set(None));
        assert!(!env_key_set(Some("  ")));
        assert!(env_key_set(Some("abc")));
    }
}

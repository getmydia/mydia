//! Admin user management under `/users`. Handlers call [`Accounts`] only.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::Json;
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use mydia_core::auth::{Principal, Role};
use mydia_http::ApiError;
use mydia_http::auth::{AdminUser, AtLeast};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::{Auth, ErrorBody, RoleBody};
use crate::{Accounts, AccountsError, AuthType, NewUser, PasswordChoice, UserSummary};

/// A user's content restrictions. Empty categories and no age mean none.
#[derive(Serialize, Deserialize, ToSchema)]
pub(crate) struct RestrictionsBody {
    /// Allowed media categories; empty means no category limit.
    #[serde(default)]
    allowed_categories: Vec<String>,
    /// Highest content age in years; `null` means no age limit.
    max_content_age: Option<i32>,
}

impl RestrictionsBody {
    fn new(restrictions: mydia_core::auth::Restrictions) -> Self {
        Self {
            allowed_categories: restrictions.allowed_categories.unwrap_or_default(),
            max_content_age: restrictions.max_content_age,
        }
    }
}

/// One row of the admin user list.
#[derive(Serialize, ToSchema)]
#[schema(as = AdminUser)]
pub(crate) struct AdminUserBody {
    id: Uuid,
    username: Option<String>,
    email: Option<String>,
    display_name: Option<String>,
    /// The avatar image URL the user set, shown in the admin list.
    avatar_url: Option<String>,
    role: RoleBody,
    auth_type: AuthType,
    last_login_at: Option<DateTime<Utc>>,
    has_totp: bool,
    passkey_count: u64,
    inserted_at: DateTime<Utc>,
    restrictions: RestrictionsBody,
}

impl AdminUserBody {
    fn new(summary: UserSummary, restrictions: mydia_core::auth::Restrictions) -> Self {
        Self {
            id: summary.id,
            username: summary.username,
            email: summary.email,
            display_name: summary.display_name,
            avatar_url: summary.avatar_url,
            role: summary.role.into(),
            auth_type: summary.auth_type,
            last_login_at: summary.last_login_at,
            has_totp: summary.has_totp,
            passkey_count: summary.passkey_count,
            inserted_at: summary.inserted_at,
            restrictions: RestrictionsBody::new(restrictions),
        }
    }

    async fn load(accounts: &Accounts, id: Uuid) -> Result<Self, AccountsError> {
        let summary = accounts
            .user_summary(id)
            .await?
            .ok_or(AccountsError::NotFound)?;
        let restrictions = accounts.restrictions(id).await?;
        Ok(Self::new(summary, restrictions))
    }
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ListQuery {
    /// Matches username, email or display name, case-insensitively.
    q: Option<String>,
    role: Option<RoleBody>,
}

/// Lists users with their restrictions.
#[utoipa::path(
    get,
    path = "/users",
    operation_id = "accounts_list_users",
    tag = "accounts",
    params(ListQuery),
    responses(
        (status = 200, description = "Users ordered by username", body = Vec<AdminUserBody>),
        (status = 403, description = "Not an admin"),
    )
)]
pub(crate) async fn list(
    AtLeast(_): AdminUser,
    Auth(auth): Auth,
    Query(query): Query<ListQuery>,
) -> Result<Json<Vec<AdminUserBody>>, ApiError> {
    let accounts = auth.accounts();
    let users = accounts
        .list_users(query.q.as_deref(), query.role.map(Role::from))
        .await?;
    let ids: Vec<Uuid> = users.iter().map(|u| u.id).collect();
    let mut restrictions = accounts.restrictions_for(&ids).await?;
    Ok(Json(
        users
            .into_iter()
            .map(|u| {
                let r = restrictions.remove(&u.id).unwrap_or_default();
                AdminUserBody::new(u, r)
            })
            .collect(),
    ))
}

#[derive(Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PasswordModeBody {
    /// Generate a password and return it once.
    Auto,
    /// Use `password`.
    Manual,
}

fn choice(
    mode: PasswordModeBody,
    password: Option<String>,
    confirmation: Option<String>,
) -> PasswordChoice {
    match mode {
        PasswordModeBody::Auto => PasswordChoice::Auto,
        PasswordModeBody::Manual => PasswordChoice::Manual {
            password: password.unwrap_or_default(),
            confirmation: confirmation.unwrap_or_default(),
        },
    }
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct CreateUserRequest {
    username: String,
    #[serde(default)]
    email: Option<String>,
    display_name: Option<String>,
    role: RoleBody,
    password_mode: PasswordModeBody,
    /// Required in `manual` mode.
    password: Option<String>,
    /// Required in `manual` mode; must equal `password`.
    password_confirmation: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct CreateUserResponse {
    user: AdminUserBody,
    /// Only in `auto` mode: shown once.
    #[serde(skip_serializing_if = "Option::is_none")]
    generated_password: Option<String>,
}

/// Creates a local account.
#[utoipa::path(
    post,
    path = "/users",
    operation_id = "accounts_create_user",
    tag = "accounts",
    request_body = CreateUserRequest,
    responses(
        (status = 201, description = "User created", body = CreateUserResponse),
        (status = 422, description = "Invalid input", body = ErrorBody),
    )
)]
pub(crate) async fn create(
    AtLeast(_): AdminUser,
    Auth(auth): Auth,
    Json(body): Json<CreateUserRequest>,
) -> Result<(StatusCode, Json<CreateUserResponse>), ApiError> {
    let accounts = auth.accounts();
    let (user, generated_password) = accounts
        .create_user_with_password(
            NewUser {
                username: body.username,
                email: body.email,
                display_name: body.display_name,
                role: body.role.into(),
                password: None,
            },
            choice(
                body.password_mode,
                body.password,
                body.password_confirmation,
            ),
        )
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(CreateUserResponse {
            user: AdminUserBody::load(accounts, user.id).await?,
            generated_password,
        }),
    ))
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct RoleRequest {
    role: RoleBody,
}

/// Changes a user's role. Demoting the last admin is refused.
#[utoipa::path(
    patch,
    path = "/users/{id}/role",
    operation_id = "accounts_set_role",
    tag = "accounts",
    params(("id" = Uuid, Path, description = "User id")),
    request_body = RoleRequest,
    responses(
        (status = 200, description = "The updated user", body = AdminUserBody),
        (status = 404, description = "No such user", body = ErrorBody),
        (status = 422, description = "The last admin cannot be demoted", body = ErrorBody),
    )
)]
pub(crate) async fn set_role(
    AtLeast(actor): AdminUser,
    Auth(auth): Auth,
    Path(id): Path<Uuid>,
    Json(body): Json<RoleRequest>,
) -> Result<Json<AdminUserBody>, ApiError> {
    let accounts = auth.accounts();
    let actor: Principal = actor;
    accounts.set_role(&actor, id, body.role.into()).await?;
    Ok(Json(AdminUserBody::load(accounts, id).await?))
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct ResetPasswordRequest {
    password_mode: PasswordModeBody,
    password: Option<String>,
    password_confirmation: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct ResetPasswordResponse {
    /// Only in `auto` mode: shown once.
    #[serde(skip_serializing_if = "Option::is_none")]
    generated_password: Option<String>,
}

/// Sets a new password on a user who has one.
#[utoipa::path(
    post,
    path = "/users/{id}/password",
    operation_id = "accounts_reset_password",
    tag = "accounts",
    params(("id" = Uuid, Path, description = "User id")),
    request_body = ResetPasswordRequest,
    responses(
        (status = 200, description = "Password reset", body = ResetPasswordResponse),
        (status = 404, description = "No such user", body = ErrorBody),
        (status = 422, description = "No local password, or invalid input", body = ErrorBody),
    )
)]
pub(crate) async fn reset_password(
    AtLeast(_): AdminUser,
    Auth(auth): Auth,
    Path(id): Path<Uuid>,
    Json(body): Json<ResetPasswordRequest>,
) -> Result<Json<ResetPasswordResponse>, ApiError> {
    let generated_password = auth
        .accounts()
        .reset_password(
            id,
            choice(
                body.password_mode,
                body.password,
                body.password_confirmation,
            ),
        )
        .await?;
    Ok(Json(ResetPasswordResponse { generated_password }))
}

/// Clears a user's TOTP, recovery codes and passkeys.
#[utoipa::path(
    post,
    path = "/users/{id}/reset-2fa",
    operation_id = "accounts_reset_second_factors",
    tag = "accounts",
    params(("id" = Uuid, Path, description = "User id")),
    responses(
        (status = 204, description = "Second factors cleared"),
        (status = 404, description = "No such user", body = ErrorBody),
    )
)]
pub(crate) async fn reset_second_factors(
    AtLeast(_): AdminUser,
    Auth(auth): Auth,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    auth.accounts().reset_second_factors(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Sets a user's content restrictions. Admins cannot be restricted.
#[utoipa::path(
    put,
    path = "/users/{id}/restrictions",
    operation_id = "accounts_set_restrictions",
    tag = "accounts",
    params(("id" = Uuid, Path, description = "User id")),
    request_body = RestrictionsBody,
    responses(
        (status = 200, description = "Restrictions saved", body = RestrictionsBody),
        (status = 404, description = "No such user", body = ErrorBody),
        (status = 422, description = "Invalid category or age, or an admin", body = ErrorBody),
    )
)]
pub(crate) async fn set_restrictions(
    AtLeast(_): AdminUser,
    Auth(auth): Auth,
    Path(id): Path<Uuid>,
    Json(body): Json<RestrictionsBody>,
) -> Result<Json<RestrictionsBody>, ApiError> {
    let saved = auth
        .accounts()
        .set_restrictions(id, body.allowed_categories, body.max_content_age)
        .await?;
    Ok(Json(RestrictionsBody::new(saved)))
}

/// Removes a user's content restrictions.
#[utoipa::path(
    delete,
    path = "/users/{id}/restrictions",
    operation_id = "accounts_clear_restrictions",
    tag = "accounts",
    params(("id" = Uuid, Path, description = "User id")),
    responses((status = 204, description = "Restrictions removed"))
)]
pub(crate) async fn clear_restrictions(
    AtLeast(_): AdminUser,
    Auth(auth): Auth,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    auth.accounts().clear_restrictions(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Deletes a user. The caller's own account and the last admin are refused.
#[utoipa::path(
    delete,
    path = "/users/{id}",
    operation_id = "accounts_delete_user",
    tag = "accounts",
    params(("id" = Uuid, Path, description = "User id")),
    responses(
        (status = 204, description = "User deleted"),
        (status = 404, description = "No such user", body = ErrorBody),
        (status = 409, description = "Other records still reference the user", body = ErrorBody),
        (status = 422, description = "Own account or last admin", body = ErrorBody),
    )
)]
pub(crate) async fn delete(
    AtLeast(actor): AdminUser,
    Auth(auth): Auth,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    auth.accounts().delete_user(&actor, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

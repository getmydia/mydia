//! Admin custom-theme management under `/api/v1/accounts/themes`: list,
//! import, rename and delete (`CustomThemes` and the admin settings page's
//! Themes section). Export is the separate browser route.

use axum::Json;
use axum::extract::Path;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use mydia_http::ApiError;
use mydia_http::auth::AdminUser;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;

use super::Auth;
use crate::{AccountsError, CustomTheme, parse_theme};

/// A stored custom daisyUI theme.
#[derive(Serialize, ToSchema)]
pub(crate) struct CustomThemeBody {
    id: Uuid,
    slug: String,
    label: String,
    scheme: String,
    #[schema(value_type = std::collections::HashMap<String, serde_json::Value>)]
    variables: serde_json::Map<String, Value>,
    base: String,
    /// Users who picked it; only the list counts them.
    selections: u64,
    inserted_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl From<CustomTheme> for CustomThemeBody {
    fn from(theme: CustomTheme) -> Self {
        Self {
            id: theme.id,
            slug: theme.slug,
            label: theme.label,
            scheme: theme.scheme,
            variables: theme.variables,
            base: theme.base,
            selections: 0,
            inserted_at: theme.inserted_at,
            updated_at: theme.updated_at,
        }
    }
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct ImportThemeRequest {
    css: String,
    #[serde(default)]
    replace: bool,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct RenameThemeRequest {
    label: String,
}

/// A custom theme as every page needs it: what the picker lists and the CSS
/// that draws it.
#[derive(Serialize, ToSchema)]
pub(crate) struct ThemeChoice {
    /// The id stored in a user's preferences, `custom-<slug>`.
    id: String,
    label: String,
    /// `light` or `dark`.
    scheme: String,
    /// The page background, `#rrggbb`.
    base: String,
    /// Validated CSS declarations for the theme's rule.
    css: String,
}

/// Every custom theme that gets a rule, by label.
pub(crate) fn choices(themes: Vec<CustomTheme>) -> Vec<ThemeChoice> {
    themes
        .into_iter()
        .filter_map(|theme| {
            Some(ThemeChoice {
                css: theme.declarations()?,
                id: theme.theme_id(),
                label: theme.label,
                scheme: theme.scheme,
                base: theme.base,
            })
        })
        .collect()
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct PreviewThemeRequest {
    css: String,
}

/// A theme as it would be imported.
#[derive(Serialize, ToSchema)]
pub(crate) struct PreviewedTheme {
    label: String,
    slug: String,
    scheme: String,
    #[schema(value_type = std::collections::HashMap<String, serde_json::Value>)]
    variables: serde_json::Map<String, Value>,
    base: String,
    /// Declarations that are not daisyUI theme variables and are dropped.
    ignored: Vec<String>,
}

/// The parsed theme, or why it cannot be imported.
#[derive(Serialize, ToSchema)]
pub(crate) struct ThemePreview {
    theme: Option<PreviewedTheme>,
    errors: Vec<String>,
}

fn parse_id(raw: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| AccountsError::NotFound.into())
}

/// Lists all custom themes ordered by label, then slug.
#[utoipa::path(
    get,
    path = "/themes",
    operation_id = "accounts_list_themes",
    tag = "accounts",
    responses(
        (status = 200, description = "Custom themes", body = Vec<CustomThemeBody>),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list(
    _admin: AdminUser,
    Auth(auth): Auth,
) -> Result<Json<Vec<CustomThemeBody>>, ApiError> {
    let accounts = auth.accounts();
    let themes = accounts.list_custom_themes().await?;
    let counts = accounts.theme_selection_counts().await?;
    Ok(Json(
        themes
            .into_iter()
            .map(|theme| {
                let selections = counts.get(&theme.theme_id()).copied().unwrap_or(0);
                CustomThemeBody {
                    selections,
                    ..CustomThemeBody::from(theme)
                }
            })
            .collect(),
    ))
}

/// Parses a theme without storing it, for the import dialog's live preview.
#[utoipa::path(
    post,
    path = "/themes/preview",
    operation_id = "accounts_preview_theme",
    tag = "accounts",
    request_body = PreviewThemeRequest,
    responses(
        (status = 200, description = "The parsed theme or its problems", body = ThemePreview),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn preview(
    _admin: AdminUser,
    Json(body): Json<PreviewThemeRequest>,
) -> Json<ThemePreview> {
    Json(match parse_theme(&body.css) {
        Ok(theme) => ThemePreview {
            theme: Some(PreviewedTheme {
                label: theme.label,
                slug: theme.slug,
                scheme: theme.scheme,
                variables: theme.variables,
                base: theme.base,
                ignored: theme.ignored,
            }),
            errors: Vec::new(),
        },
        Err(errors) => ThemePreview {
            theme: None,
            errors,
        },
    })
}

/// Imports a daisyUI theme from its `@plugin` CSS block.
#[utoipa::path(
    post,
    path = "/themes",
    operation_id = "accounts_import_theme",
    tag = "accounts",
    request_body = ImportThemeRequest,
    responses(
        (status = 201, description = "Imported theme", body = CustomThemeBody),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 409, description = "A theme with this name already exists"),
        (status = 422, description = "Invalid theme CSS")
    )
)]
pub(crate) async fn import(
    _admin: AdminUser,
    Auth(auth): Auth,
    Json(body): Json<ImportThemeRequest>,
) -> Result<(StatusCode, Json<CustomThemeBody>), ApiError> {
    let theme = auth
        .accounts()
        .import_custom_theme(&body.css, body.replace)
        .await?;
    Ok((StatusCode::CREATED, Json(CustomThemeBody::from(theme))))
}

/// Renames a custom theme, keeping its slug.
#[utoipa::path(
    patch,
    path = "/themes/{id}",
    operation_id = "accounts_rename_theme",
    tag = "accounts",
    params(("id" = String, Path, description = "Theme id")),
    request_body = RenameThemeRequest,
    responses(
        (status = 200, description = "Renamed theme", body = CustomThemeBody),
        (status = 404, description = "Theme not found"),
        (status = 422, description = "Invalid label")
    )
)]
pub(crate) async fn rename(
    _admin: AdminUser,
    Auth(auth): Auth,
    Path(id): Path<String>,
    Json(body): Json<RenameThemeRequest>,
) -> Result<Json<CustomThemeBody>, ApiError> {
    let theme = auth
        .accounts()
        .rename_custom_theme(parse_id(&id)?, &body.label)
        .await?;
    Ok(Json(CustomThemeBody::from(theme)))
}

/// Deletes a custom theme.
#[utoipa::path(
    delete,
    path = "/themes/{id}",
    operation_id = "accounts_delete_theme",
    tag = "accounts",
    params(("id" = String, Path, description = "Theme id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 404, description = "Theme not found")
    )
)]
pub(crate) async fn delete(
    _admin: AdminUser,
    Auth(auth): Auth,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    auth.accounts().delete_custom_theme(parse_id(&id)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

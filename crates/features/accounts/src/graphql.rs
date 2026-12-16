//! The player GraphQL fields this slice owns, merged by the server into
//! `RootQueryType` and `RootMutationType`: sign-in, token refreshes and API
//! keys (`resolvers/auth_resolver.ex`, `api_key_resolver.ex`,
//! `remote_access_resolver.ex`). Resolvers only call the service API.

use std::net::IpAddr;
use std::sync::Arc;

use async_graphql::{Context, ID, InputObject, Object, Result, SimpleObject};
use mydia_core::auth::AuthMethod;
use mydia_graphql::errors::message_with;
use mydia_graphql::{CtxExt as _, GqlDateTime, RequireAuth, Source};
use serde_json::json;
use uuid::Uuid;

use crate::authn::AccountsAuthenticator;
use crate::authn::player::{LoginDevice, PlayerSignIn};
use crate::entities::users;
use crate::{Accounts, AccountsError, ApiKeyInfo};

/// User information
#[derive(SimpleObject)]
#[graphql(name = "User")]
struct UserType {
    /// User ID
    id: ID,
    /// Username
    username: Option<String>,
    /// Email address
    email: Option<String>,
    /// Display name
    display_name: Option<String>,
}

impl From<users::Model> for UserType {
    fn from(user: users::Model) -> Self {
        Self {
            id: ID(user.id.0.hyphenated().to_string()),
            username: user.username,
            email: user.email,
            display_name: user.display_name,
        }
    }
}

/// Result of login mutation
#[derive(SimpleObject, Default)]
struct LoginResult {
    /// JWT authentication token. Null when totpRequired is true
    token: Option<String>,
    /// Authenticated user information. Null when totpRequired is true
    user: Option<UserType>,
    /// Token expiration in seconds. Null when totpRequired is true
    expires_in: Option<i32>,
    /// True when the account needs a TOTP or recovery code; pass challengeToken to verifyTotp
    totp_required: bool,
    /// Short-lived token for verifyTotp. Set only when totpRequired is true
    challenge_token: Option<String>,
}

impl From<PlayerSignIn> for LoginResult {
    fn from(sign_in: PlayerSignIn) -> Self {
        match sign_in {
            PlayerSignIn::Token {
                user,
                token,
                expires_in,
            } => Self {
                token: Some(token),
                user: Some((*user).into()),
                expires_in: i32::try_from(expires_in).ok(),
                ..Self::default()
            },
            PlayerSignIn::TotpRequired { challenge } => Self {
                totp_required: true,
                challenge_token: Some(challenge),
                ..Self::default()
            },
        }
    }
}

/// Input for login mutation
#[derive(InputObject)]
struct LoginInput {
    /// Username or email
    username: String,
    /// User password
    password: String,
    /// Unique device identifier
    device_id: String,
    /// Human-readable device name
    device_name: String,
    /// Platform (ios, android, web)
    platform: String,
}

/// Input for verifyTotp mutation
#[derive(InputObject)]
struct VerifyTotpInput {
    /// challengeToken from login
    challenge_token: String,
    /// 6-digit TOTP code or a recovery code
    code: String,
}

/// Media access token for direct media requests
#[derive(SimpleObject)]
struct MediaToken {
    /// JWT token for media access
    token: String,
    /// Token expiration timestamp
    expires_at: GqlDateTime,
    /// List of granted permissions
    permissions: Vec<String>,
}

/// Access token for authenticating GraphQL and API requests
#[derive(SimpleObject)]
struct AccessToken {
    /// JWT access token
    token: String,
    /// Token expiration timestamp
    expires_at: GqlDateTime,
}

/// API key for programmatic access
#[derive(SimpleObject)]
struct ApiKey {
    /// API key ID
    id: ID,
    /// User-given name
    name: String,
    /// Key prefix for identification
    key_prefix: String,
    /// List of granted permissions
    permissions: Vec<String>,
    /// Last time the key was used
    last_used_at: Option<GqlDateTime>,
    /// Optional expiration timestamp
    expires_at: Option<GqlDateTime>,
    /// Revocation timestamp
    revoked_at: Option<GqlDateTime>,
    /// Creation timestamp
    inserted_at: GqlDateTime,
}

impl From<ApiKeyInfo> for ApiKey {
    fn from(key: ApiKeyInfo) -> Self {
        Self {
            id: ID(key.id.hyphenated().to_string()),
            name: key.name,
            key_prefix: key.key_prefix.unwrap_or_default(),
            permissions: key.permissions,
            last_used_at: key.last_used_at.map(GqlDateTime::secs),
            expires_at: key.expires_at.map(GqlDateTime::secs),
            revoked_at: key.revoked_at.map(GqlDateTime::secs),
            inserted_at: GqlDateTime::secs(key.inserted_at),
        }
    }
}

/// Result of creating an API key
#[derive(SimpleObject)]
struct CreateApiKeyResult {
    /// The created API key
    api_key: ApiKey,
    /// The plain API key (shown only once)
    key: String,
}

/// The caller's address, `None` for p2p.
fn caller_ip(ctx: &Context<'_>) -> Option<IpAddr> {
    match ctx.gql().source {
        Source::Http { ip } => Some(ip),
        Source::P2p { .. } => None,
    }
}

fn authenticator(ctx: &Context<'_>) -> Result<Arc<AccountsAuthenticator>> {
    ctx.gql()
        .state
        .services
        .get::<AccountsAuthenticator>()
        .ok_or_else(|| async_graphql::Error::new("Authentication is not available"))
}

fn accounts(ctx: &Context<'_>) -> Result<Arc<Accounts>> {
    ctx.gql()
        .state
        .services
        .get::<Accounts>()
        .ok_or_else(|| async_graphql::Error::new("Authentication is not available"))
}

/// An Ecto changeset's `details`: `{field: [message]}`.
fn details(error: &AccountsError) -> serde_json::Value {
    match error {
        AccountsError::Invalid { field, message } if !field.is_empty() => {
            json!({ field: [message] })
        }
        _ => json!({}),
    }
}

/// Root query fields owned by `accounts`.
#[derive(Default)]
pub struct AccountsQuery;

#[Object]
impl AccountsQuery {
    /// List all API keys for the current user
    #[graphql(name = "apiKeys", guard = "RequireAuth")]
    async fn api_keys(&self, ctx: &Context<'_>) -> Result<Option<Vec<Option<ApiKey>>>> {
        let user = ctx.user()?.user_id;
        let keys = accounts(ctx)?.list_api_keys(user).await.map_err(|error| {
            tracing::error!(%error, "could not list API keys");
            async_graphql::Error::new("Internal server error")
        })?;
        Ok(Some(keys.into_iter().map(|k| Some(k.into())).collect()))
    }
}

/// Root mutation fields owned by `accounts`.
#[derive(Default)]
pub struct AccountsMutation;

#[Object]
impl AccountsMutation {
    /// Login with username/password and device information
    async fn login(&self, ctx: &Context<'_>, input: LoginInput) -> Result<Option<LoginResult>> {
        let device = LoginDevice {
            client_device_id: input.device_id,
            name: input.device_name,
            platform: input.platform,
        };
        let sign_in = authenticator(ctx)?
            .player_login(caller_ip(ctx), &input.username, &input.password, device)
            .await?;
        Ok(Some(sign_in.into()))
    }

    /// Complete a login that returned totpRequired
    #[graphql(name = "verifyTotp")]
    async fn verify_totp(
        &self,
        ctx: &Context<'_>,
        input: VerifyTotpInput,
    ) -> Result<Option<LoginResult>> {
        let sign_in = authenticator(ctx)?
            .player_verify_totp(caller_ip(ctx), &input.challenge_token, &input.code)
            .await?;
        Ok(Some(sign_in.into()))
    }

    /// Refresh a media access token before it expires
    #[graphql(name = "refreshMediaToken")]
    async fn refresh_media_token(
        &self,
        ctx: &Context<'_>,
        token: String,
    ) -> Result<Option<MediaToken>> {
        let fresh = authenticator(ctx)?.refresh_media_token(&token).await?;
        Ok(Some(MediaToken {
            token: fresh.token,
            expires_at: GqlDateTime::secs(fresh.expires_at),
            permissions: fresh.permissions,
        }))
    }

    /// Exchange a pairing device token for a fresh access token
    #[graphql(name = "refreshAccessToken")]
    async fn refresh_access_token(
        &self,
        ctx: &Context<'_>,
        device_token: String,
    ) -> Result<Option<AccessToken>> {
        let fresh = authenticator(ctx)?
            .refresh_access_token(caller_ip(ctx), &device_token)
            .await?;
        Ok(Some(AccessToken {
            token: fresh.token,
            expires_at: GqlDateTime::secs(fresh.expires_at),
        }))
    }

    /// Create a new API key for the current user
    #[graphql(name = "createApiKey", guard = "RequireAuth")]
    async fn create_api_key(
        &self,
        ctx: &Context<'_>,
        name: String,
        permissions: Option<Vec<String>>,
        expires_at: Option<GqlDateTime>,
    ) -> Result<Option<CreateApiKeyResult>> {
        let user = ctx.user()?;
        // A media token never signs in to GraphQL; refused all the same.
        if user.method == AuthMethod::MediaToken {
            return Err(async_graphql::Error::new(
                "API keys cannot be created from a device/media token; sign in to manage API keys",
            ));
        }
        let permissions =
            permissions.unwrap_or_else(|| vec!["read".to_owned(), "write".to_owned()]);
        match accounts(ctx)?
            .create_api_key_with(
                user.user_id,
                &name,
                permissions,
                expires_at.map(|at| at.value()),
            )
            .await
        {
            Ok((key, plain)) => Ok(Some(CreateApiKeyResult {
                api_key: key.into(),
                key: plain,
            })),
            Err(error) => {
                tracing::warn!(%error, "could not create an API key");
                Err(message_with("Failed to create API key", details(&error)))
            }
        }
    }

    /// Revoke an API key
    #[graphql(name = "revokeApiKey", guard = "RequireAuth")]
    async fn revoke_api_key(&self, ctx: &Context<'_>, id: ID) -> Result<Option<ApiKey>> {
        let (accounts, user, id) = owned_key(ctx, &id).await?;
        match accounts.revoke_api_key(user, id).await {
            Ok(key) => Ok(Some(key.into())),
            Err(error) => {
                tracing::warn!(%error, "could not revoke an API key");
                Err(message_with("Failed to revoke API key", details(&error)))
            }
        }
    }

    /// Delete an API key
    #[graphql(name = "deleteApiKey", guard = "RequireAuth")]
    async fn delete_api_key(&self, ctx: &Context<'_>, id: ID) -> Result<Option<bool>> {
        let (accounts, user, id) = owned_key(ctx, &id).await?;
        match accounts.delete_api_key(user, id).await {
            Ok(()) => Ok(Some(true)),
            Err(error) => {
                tracing::warn!(%error, "could not delete an API key");
                Err(message_with("Failed to delete API key", details(&error)))
            }
        }
    }
}

/// The key `id` of the caller: `not_found` when there is none and
/// `forbidden` when it is someone else's, as the resolver's atoms read.
async fn owned_key(ctx: &Context<'_>, id: &ID) -> Result<(Arc<Accounts>, Uuid, Uuid)> {
    let user = ctx.user()?.user_id;
    let accounts = accounts(ctx)?;
    let not_found = || async_graphql::Error::new("not_found");
    let id = Uuid::parse_str(id).map_err(|_| not_found())?;
    let owner = accounts.api_key_owner(id).await.map_err(|error| {
        tracing::error!(%error, "could not look up an API key");
        async_graphql::Error::new("Internal server error")
    })?;
    match owner {
        None => Err(not_found()),
        Some(owner) if owner != user => Err(async_graphql::Error::new("forbidden")),
        Some(_) => Ok((accounts, user, id)),
    }
}

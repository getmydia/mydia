//! OIDC (`Mydia.Accounts.OidcIdentity`, `MydiaWeb.AuthController`,
//! `MydiaWeb.OidcRedirectUri`, `Mydia.Config.Schema.AuthChangeset`).

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use mydia_config::{Config, ConfigHandle};
use mydia_core::auth::Role;
use mydia_db::DbError;
use mydia_db::types::DbUuid;
use mydia_http::ListenerOrigin;
use mydia_net::{Client, Method as NetMethod, NetError, RawRequest};
use rand::RngCore as _;
use regex::Regex;
use sea_orm::sea_query::{Expr, ExprTrait as _, Func};
use sea_orm::{
    ActiveModelTrait as _, ActiveValue::Set, ColumnTrait as _, EntityTrait as _,
    IntoActiveModel as _, QueryFilter as _, SqlErr,
};
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::crypto::jwt::Claims as TokenClaims;
use crate::entities::users;
use crate::prefs::insert_pending;
use crate::settings;
use crate::users::{to_user, valid_email};
use crate::{Accounts, AccountsError, User};

/// `typ` of the signed OIDC flow state token.
pub const OIDC_STATE: &str = "oidc_state";
/// `typ` of the signed link-intent token.
pub const OIDC_LINK_INTENT: &str = "oidc_link_intent";
/// `@link_intent_ttl_seconds` and the state lifetime.
pub const STATE_TTL: TimeDelta = TimeDelta::seconds(600);
/// How long a discovery document or JWKS is cached.
const CACHE_TTL_SECS: i64 = 300;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

/// The OIDC settings resolved from the current configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcConfig {
    pub enabled: bool,
    pub issuer: Option<String>,
    pub discovery_document_uri: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub redirect_uri: Option<String>,
    pub scopes: String,
    pub link_by_email: bool,
    pub default_role: Role,
}

fn typed_string(config: &Config, def: &mydia_config::SettingDef) -> Option<String> {
    config
        .typed(def)
        .and_then(|v| v.as_str().map(str::to_owned))
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

/// `raw` without the parts of a URL that can hold a credential: the user and
/// password, the query and the fragment.
fn loggable(raw: &str) -> String {
    let Ok(mut url) = url::Url::parse(raw) else {
        return "(not a URL)".to_owned();
    };
    if url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
    {
        // As written: the provider compares it character by character.
        return raw.to_owned();
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    url.to_string()
}

impl OidcConfig {
    /// Reads every `auth.oidc_*` setting through its registered definition.
    pub fn from_config(config: &Config) -> Self {
        let enabled = config.typed(&settings::OIDC_ENABLED) == Some(Value::Bool(true));
        let link_by_email = config.typed(&settings::OIDC_LINK_BY_EMAIL) == Some(Value::Bool(true));
        let default_role = config
            .typed(&settings::OIDC_DEFAULT_ROLE)
            .and_then(|v| v.as_str().and_then(Role::parse))
            .unwrap_or(Role::Guest);
        Self {
            enabled,
            issuer: typed_string(config, &settings::OIDC_ISSUER),
            discovery_document_uri: typed_string(config, &settings::OIDC_DISCOVERY_DOCUMENT_URI),
            client_id: typed_string(config, &settings::OIDC_CLIENT_ID),
            client_secret: typed_string(config, &settings::OIDC_CLIENT_SECRET),
            redirect_uri: typed_string(config, &settings::OIDC_REDIRECT_URI),
            scopes: typed_string(config, &settings::OIDC_SCOPES)
                .unwrap_or_else(|| "openid profile email".to_owned()),
            link_by_email,
            default_role,
        }
    }

    /// An OIDC provider is usable when a client id, secret and either an
    /// issuer or a discovery document URI are configured. Elixir's runtime
    /// configures Ueberauth from those variables regardless of
    /// `auth.oidc_enabled`.
    pub fn configured(&self) -> bool {
        self.client_id.is_some()
            && self.client_secret.is_some()
            && (self.issuer.is_some() || self.discovery_document_uri.is_some())
    }

    /// Logs the configuration at boot, without the secret, so a mismatch
    /// with the identity provider can be read from the log (`runtime.exs`).
    pub fn log(&self, server: &mydia_config::ServerConfig) {
        if self.configured() {
            tracing::info!(
                issuer = %loggable(self.expected_issuer().as_deref().unwrap_or_default()),
                client_id = self.client_id.as_deref().unwrap_or_default(),
                redirect_uri = %loggable(&self.redirect_uri(server, None, "oidc")),
                "OIDC sign-in is configured"
            );
        }
    }

    fn discovery_url(&self) -> Option<String> {
        if let Some(uri) = &self.discovery_document_uri {
            return Some(uri.clone());
        }
        self.issuer.as_ref().map(|issuer| {
            format!(
                "{}/.well-known/openid-configuration",
                issuer.trim_end_matches('/')
            )
        })
    }

    /// The issuer the discovery document must name. `OIDC_DISCOVERY_DOCUMENT_URI`
    /// is a legacy alias for `OIDC_ISSUER`: Elixir strips its
    /// `/.well-known/openid-configuration` suffix.
    pub fn expected_issuer(&self) -> Option<String> {
        if let Some(issuer) = &self.issuer {
            return Some(issuer.clone());
        }
        self.discovery_document_uri.as_deref().and_then(|uri| {
            uri.strip_suffix("/.well-known/openid-configuration")
                .map(str::to_owned)
        })
    }

    /// `OIDC_REDIRECT_URI`, else `https://{url_host}/auth/{provider}/callback`
    /// (`MydiaWeb.OidcRedirectUri.default/1`: always `https` and the
    /// configured host, never the public origin's scheme or port).
    ///
    /// Both name one address. A sign-in that started on another one the server
    /// has (`listener`) must come back there, where the browser keeps the
    /// state cookie.
    pub fn redirect_uri(
        &self,
        server: &mydia_config::ServerConfig,
        listener: Option<&ListenerOrigin>,
        provider: &str,
    ) -> String {
        if let Some(ListenerOrigin(origin)) = listener {
            return format!("{origin}/auth/{provider}/callback");
        }
        self.redirect_uri
            .clone()
            .unwrap_or_else(|| format!("https://{}/auth/{provider}/callback", server.url_host))
    }
}

/// Why an OIDC step or identity operation failed.
#[derive(Debug, thiserror::Error)]
pub enum OidcError {
    #[error("OIDC authentication is not configured")]
    NotConfigured,
    #[error("the identity provider could not be reached")]
    ProviderUnavailable,
    #[error("invalid OIDC state")]
    InvalidState,
    #[error("the token exchange failed")]
    TokenExchange,
    #[error("the ID token is invalid")]
    InvalidIdToken,
    #[error("the userinfo request failed")]
    UserInfoFailed,
    #[error("the userinfo subject does not match the ID token")]
    BadSubject,
    #[error("an account with this email already exists")]
    EmailTaken,
    #[error("this SSO account is already linked to another account")]
    IdentityTaken,
    #[error("this account is already linked to an SSO account")]
    AlreadyLinked,
    #[error("this account has no linked SSO identity")]
    NotLinked,
    #[error("local authentication is disabled")]
    LocalAuthDisabled,
    #[error("the account has no local credential")]
    NoLocalCredential,
    #[error("{field} {message}")]
    Invalid { field: String, message: String },
    #[error("not found")]
    NotFound,
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("{0}")]
    Internal(String),
    /// A provider failure `UeberauthOidcc.Error.describe_error/2` describes,
    /// rendered by `AuthController.format_errors/1` as
    /// `"{message} ({message_key})"`.
    #[error("{message} ({message_key})")]
    Ueberauth {
        code: &'static str,
        message: String,
        message_key: String,
    },
}

impl From<sea_orm::DbErr> for OidcError {
    fn from(err: sea_orm::DbErr) -> Self {
        Self::Db(DbError::Query(err))
    }
}

impl From<AccountsError> for OidcError {
    fn from(err: AccountsError) -> Self {
        match err {
            AccountsError::Invalid { field, message } => Self::Invalid { field, message },
            AccountsError::NotFound => Self::NotFound,
            AccountsError::Conflict(message) | AccountsError::Hash(message) => {
                Self::Internal(message)
            }
            AccountsError::Forbidden => Self::Internal("forbidden".to_owned()),
            AccountsError::Db(error) => Self::Db(error),
            AccountsError::Settings(error) => Self::Internal(error.to_string()),
            AccountsError::Io(error) => Self::Internal(error.to_string()),
        }
    }
}

impl OidcError {
    /// The redirect `?error=` code (and the API error code) for a failure.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotConfigured => "oidc_not_configured",
            // Rendered as `RuntimeUeberauth`'s "The identity provider did not
            // respond in time. Please try again."
            Self::ProviderUnavailable => "oidc_unavailable",
            Self::InvalidState => "oidc_invalid_state",
            Self::TokenExchange => "oidc_token_failed",
            Self::InvalidIdToken => "oidc_invalid_token",
            Self::UserInfoFailed => "oidc_userinfo_failed",
            Self::BadSubject => "oidc_invalid_subject",
            Self::EmailTaken => "oidc_email_taken",
            Self::IdentityTaken => "oidc_identity_taken",
            Self::AlreadyLinked => "oidc_already_linked",
            Self::NotLinked => "oidc_not_linked",
            Self::LocalAuthDisabled => "oidc_local_auth_disabled",
            Self::NoLocalCredential => "oidc_no_local_credential",
            Self::Invalid { .. } => "invalid",
            Self::NotFound => "not_found",
            Self::Db(_) | Self::Internal(_) => "internal",
            Self::Ueberauth { code, .. } => code,
        }
    }

    /// `AuthController.format_errors/1`'s text when the failure is one
    /// Ueberauth describes from the provider's error.
    pub fn detail(&self) -> Option<String> {
        match self {
            Self::Ueberauth {
                message,
                message_key,
                ..
            } => Some(format!("{message} ({message_key})")),
            _ => None,
        }
    }

    /// `UeberauthOidcc.Error.describe_error/2` for a token endpoint refusal
    /// with an OAuth error document: `error_description (error)`.
    fn token_endpoint_error(body: &Value) -> Self {
        let Some(error) = body.get("error").and_then(Value::as_str) else {
            return Self::TokenExchange;
        };
        let description = body
            .get("error_description")
            .and_then(Value::as_str)
            .unwrap_or_default();
        Self::Ueberauth {
            code: "oidc_token_failed",
            message: description.to_owned(),
            message_key: error.to_owned(),
        }
    }

    /// `UeberauthOidcc.Error.describe_error({:missing_claim, {claim, expected}, claims}, _)`.
    fn invalid_claim(claim: &str, expected: &str, value: Option<&Value>) -> Self {
        let actual = value.map_or_else(|| "nil".to_owned(), elixir_inspect);
        Self::Ueberauth {
            code: "oidc_invalid_token",
            message: format!("Received invalid claim {claim}: expected {expected}, got {actual}"),
            message_key: claim.to_owned(),
        }
    }

    /// `UeberauthOidcc.Error.describe_error({:missing_claim, claim, _}, _)`.
    fn missing_claim(claim: &str) -> Self {
        Self::Ueberauth {
            code: "oidc_invalid_token",
            message: format!("Missing required claim {claim}"),
            message_key: claim.to_owned(),
        }
    }

    /// An error Ueberauth describes only by its inspected reason under
    /// `handle_callback!`.
    fn described_id_token(message: &str) -> Self {
        Self::Ueberauth {
            code: "oidc_invalid_token",
            message: message.to_owned(),
            message_key: "handle_callback!".to_owned(),
        }
    }
}

/// Elixir's `inspect/1` for the claim values Ueberauth's messages interpolate.
fn elixir_inspect(value: &Value) -> String {
    match value {
        Value::Null => "nil".to_owned(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::String(value) => format!("{value:?}"),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(elixir_inspect)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by_key(|(key, _)| *key);
            let fields: Vec<_> = entries
                .into_iter()
                .map(|(key, value)| {
                    format!(
                        "{} => {}",
                        elixir_inspect(&Value::String(key.clone())),
                        elixir_inspect(value)
                    )
                })
                .collect();
            format!("%{{{}}}", fields.join(", "))
        }
    }
}

/// Why an account cannot unlink SSO (`OidcIdentity.unlink_blocker/1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OidcUnlinkBlocker {
    NotLinked,
    LocalAuthDisabled,
    NoLocalCredential,
}

impl OidcUnlinkBlocker {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotLinked => "not_linked",
            Self::LocalAuthDisabled => "local_auth_disabled",
            Self::NoLocalCredential => "no_local_credential",
        }
    }
}

/// Attributes extracted from verified OIDC claims (`AuthController.process_oidc_auth`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcUserAttrs {
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
    pub role: String,
    pub preferred_username: Option<String>,
    pub email_verified: bool,
    /// `auth.oidc_link_by_email`, captured from the config at sign-in time.
    pub link_by_email: bool,
}

/// The identity claims from a completed callback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcLogin {
    pub sub: String,
    pub attrs: OidcUserAttrs,
}

/// Provider metadata from the discovery document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderMetadata {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub jwks_uri: String,
    pub userinfo_endpoint: Option<String>,
    /// `token_endpoint_auth_methods_supported`, with the OIDC spec default
    /// `["client_secret_basic"]` when the provider omits it.
    pub token_endpoint_auth_methods: Vec<String>,
    /// `id_token_signing_alg_values_supported`: the algorithms oidcc accepts
    /// for ID tokens (`oidcc_token` verifies against exactly this list).
    /// `OpenID` Connect Discovery requires the field and oidcc rejects a
    /// document without it; an absent one reads as `["RS256"]` here, the
    /// default every provider must support.
    pub id_token_signing_algs: Vec<String>,
}

/// How the token endpoint authenticates the client: Elixir's preferred order
/// `[:client_secret_post, :client_secret_basic]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenAuthMethod {
    ClientSecretPost,
    ClientSecretBasic,
}

fn required_url(object: &Map<String, Value>, name: &str) -> Result<String, OidcError> {
    let value = object
        .get(name)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(OidcError::ProviderUnavailable)?;
    let parsed = url::Url::parse(value).map_err(|_| OidcError::ProviderUnavailable)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(OidcError::ProviderUnavailable);
    }
    Ok(value.to_owned())
}

impl ProviderMetadata {
    fn from_value(value: &Value) -> Result<Self, OidcError> {
        let object = value.as_object().ok_or(OidcError::ProviderUnavailable)?;
        let issuer = object
            .get("issuer")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or(OidcError::ProviderUnavailable)?;
        let parsed = url::Url::parse(issuer).map_err(|_| OidcError::ProviderUnavailable)?;
        if parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(OidcError::ProviderUnavailable);
        }
        let userinfo_endpoint = match object.get("userinfo_endpoint") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.is_empty() => None,
            Some(Value::String(s)) => {
                url::Url::parse(s).map_err(|_| OidcError::ProviderUnavailable)?;
                Some(s.clone())
            }
            Some(_) => return Err(OidcError::ProviderUnavailable),
        };
        let token_endpoint_auth_methods = match object.get("token_endpoint_auth_methods_supported")
        {
            None | Some(Value::Null) => vec!["client_secret_basic".to_owned()],
            Some(Value::Array(values)) => values
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .map(str::to_owned)
                        .ok_or(OidcError::ProviderUnavailable)
                })
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => return Err(OidcError::ProviderUnavailable),
        };
        let id_token_signing_algs = match object.get("id_token_signing_alg_values_supported") {
            None | Some(Value::Null) => vec!["RS256".to_owned()],
            Some(Value::Array(values)) => values
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .map(str::to_owned)
                        .ok_or(OidcError::ProviderUnavailable)
                })
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => return Err(OidcError::ProviderUnavailable),
        };
        Ok(Self {
            issuer: issuer.to_owned(),
            authorization_endpoint: required_url(object, "authorization_endpoint")?,
            token_endpoint: required_url(object, "token_endpoint")?,
            jwks_uri: required_url(object, "jwks_uri")?,
            userinfo_endpoint,
            token_endpoint_auth_methods,
            id_token_signing_algs,
        })
    }

    fn token_auth_method(&self) -> Result<TokenAuthMethod, OidcError> {
        let supports = |method: &str| {
            self.token_endpoint_auth_methods
                .iter()
                .any(|supported| supported == method)
        };
        if supports("client_secret_post") {
            Ok(TokenAuthMethod::ClientSecretPost)
        } else if supports("client_secret_basic") {
            Ok(TokenAuthMethod::ClientSecretBasic)
        } else {
            Err(OidcError::TokenExchange)
        }
    }
}

/// `oidcc_http_util.basic_auth_header/2`: form-urlencoded client id and
/// secret joined by `:`, then base64, as OAuth 2.0 section 2.3.1 requires.
fn basic_auth_header(client_id: &str, client_secret: &str) -> String {
    use base64::Engine as _;
    let encoded = |value: &str| -> String {
        url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
    };
    let credentials = format!("{}:{}", encoded(client_id), encoded(client_secret));
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(credentials)
    )
}

/// An HTTP failure talking to the identity provider.
#[derive(Debug, Clone, thiserror::Error)]
pub enum OidcHttpError {
    #[error("request failed: {0}")]
    Network(String),
    #[error("HTTP {0}")]
    Status(u16),
    #[error("invalid response body: {0}")]
    Decode(String),
}

/// The outbound HTTP seam for OIDC. The default implementation uses
/// `mydia-net`; tests register an in-process fake in `Services`.
#[async_trait]
pub trait OidcTransport: Send + Sync {
    async fn get_json(&self, url: &str) -> Result<Value, OidcHttpError>;
    async fn post_form(
        &self,
        url: &str,
        form: &[(String, String)],
        authorization: Option<&str>,
    ) -> Result<(u16, Value), OidcHttpError>;
    async fn get_userinfo(&self, url: &str, access_token: &str) -> Result<Value, OidcHttpError>;
}

struct NetTransport {
    config: ConfigHandle,
    client: OnceLock<Client>,
}

impl NetTransport {
    fn new(config: ConfigHandle) -> Self {
        Self {
            config,
            client: OnceLock::new(),
        }
    }

    fn client(&self) -> Client {
        self.client
            .get_or_init(|| Client::new(&self.config.current()))
            .clone()
    }
}

fn net_error(error: NetError) -> OidcHttpError {
    match error {
        NetError::Status(code) => OidcHttpError::Status(code),
        NetError::Decode(message) => OidcHttpError::Decode(message),
        NetError::Url(message) | NetError::Request(message) | NetError::Io(message) => {
            OidcHttpError::Network(message)
        }
        NetError::ProxyUnavailable | NetError::TooLarge(_) => {
            OidcHttpError::Network(error.to_string())
        }
    }
}

#[async_trait]
impl OidcTransport for NetTransport {
    async fn get_json(&self, url: &str) -> Result<Value, OidcHttpError> {
        self.client()
            .get_json(url, HTTP_TIMEOUT)
            .await
            .map_err(net_error)
    }

    async fn post_form(
        &self,
        url: &str,
        form: &[(String, String)],
        authorization: Option<&str>,
    ) -> Result<(u16, Value), OidcHttpError> {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form)
            .finish();
        let mut request = RawRequest::method(NetMethod::Post, url, HTTP_TIMEOUT)
            .header("accept", "application/json")
            .raw_body(body, Some("application/x-www-form-urlencoded"));
        if let Some(authorization) = authorization {
            request = request.header("authorization", authorization);
        }
        let reply = self.client().raw(request).await.map_err(net_error)?;
        let value = reply.json().unwrap_or(Value::Null);
        Ok((reply.status, value))
    }

    async fn get_userinfo(&self, url: &str, access_token: &str) -> Result<Value, OidcHttpError> {
        let request = RawRequest::get(url, HTTP_TIMEOUT)
            .header("authorization", format!("Bearer {access_token}"))
            .header("accept", "application/json");
        let reply = self.client().raw(request).await.map_err(net_error)?;
        if !(200..300).contains(&reply.status) {
            return Err(OidcHttpError::Status(reply.status));
        }
        serde_json::from_slice(&reply.body).map_err(|err| OidcHttpError::Decode(err.to_string()))
    }
}

#[derive(Debug, Clone)]
struct CachedProvider {
    url: String,
    metadata: ProviderMetadata,
    fetched_at: DateTime<Utc>,
}

#[derive(Clone)]
struct CachedJwks {
    url: String,
    set: JwkSet,
    fetched_at: DateTime<Utc>,
}

#[derive(Default)]
struct OidcCache {
    provider: Option<CachedProvider>,
    jwks: Option<CachedJwks>,
}

fn fresh(fetched_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    let age = (now - fetched_at).num_seconds();
    (0..CACHE_TTL_SECS).contains(&age)
}

/// The OIDC client: discovery/JWKS caching and the authorization-code flow.
pub struct OidcService {
    config: ConfigHandle,
    transport: OnceLock<Arc<dyn OidcTransport>>,
    cache: Mutex<OidcCache>,
}

impl std::fmt::Debug for OidcService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OidcService").finish_non_exhaustive()
    }
}

/// The state carried from the authorization redirect to the callback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcState {
    pub state: String,
    pub nonce: String,
    pub verifier: String,
    pub redirect_uri: String,
    pub provider: String,
}

impl OidcState {
    pub fn claims(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("state".into(), Value::from(self.state.clone()));
        map.insert("nonce".into(), Value::from(self.nonce.clone()));
        map.insert("verifier".into(), Value::from(self.verifier.clone()));
        map.insert(
            "redirect_uri".into(),
            Value::from(self.redirect_uri.clone()),
        );
        map.insert("provider".into(), Value::from(self.provider.clone()));
        map
    }

    pub fn from_claims(claims: &TokenClaims) -> Option<Self> {
        let text = |key: &str| {
            claims
                .extra
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        Some(Self {
            state: text("state")?,
            nonce: text("nonce")?,
            verifier: text("verifier")?,
            redirect_uri: text("redirect_uri")?,
            provider: text("provider")?,
        })
    }
}

/// The authorization redirect and the state to keep in the session cookie.
#[derive(Debug, Clone)]
pub struct AuthorizationStart {
    pub url: String,
    pub state: OidcState,
}

fn random_bytes(len: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; len];
    rand::rng().fill_bytes(&mut bytes);
    bytes
}

fn encode64(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn base64url_random(len: usize) -> String {
    encode64(&random_bytes(len))
}

impl OidcService {
    pub(crate) fn new(config: ConfigHandle) -> Self {
        Self {
            config,
            transport: OnceLock::new(),
            cache: Mutex::new(OidcCache::default()),
        }
    }

    /// Installs a transport (tests); only the first call has an effect.
    pub(crate) fn set_transport(&self, transport: Arc<dyn OidcTransport>) {
        let _ = self.transport.set(transport);
    }

    fn transport(&self) -> Arc<dyn OidcTransport> {
        self.transport
            .get_or_init(|| Arc::new(NetTransport::new(self.config.clone())))
            .clone()
    }

    /// The effective OIDC configuration, read per request.
    pub fn config(&self) -> OidcConfig {
        OidcConfig::from_config(&self.config.current())
    }

    async fn provider_metadata(
        &self,
        cfg: &OidcConfig,
        now: DateTime<Utc>,
    ) -> Result<ProviderMetadata, OidcError> {
        let url = cfg.discovery_url().ok_or(OidcError::NotConfigured)?;
        if let Ok(cache) = self.cache.lock()
            && let Some(cached) = &cache.provider
            && cached.url == url
            && fresh(cached.fetched_at, now)
        {
            return Ok(cached.metadata.clone());
        }
        let value = self.transport().get_json(&url).await.map_err(|error| {
            tracing::warn!(%error, "OIDC discovery failed");
            OidcError::ProviderUnavailable
        })?;
        let metadata = ProviderMetadata::from_value(&value)?;
        if let Some(expected) = cfg.expected_issuer()
            && metadata.issuer != expected
        {
            tracing::warn!(
                expected = %loggable(&expected),
                found = %loggable(&metadata.issuer),
                "OIDC discovery issuer mismatch"
            );
            return Err(OidcError::ProviderUnavailable);
        }
        if let Ok(mut cache) = self.cache.lock() {
            cache.provider = Some(CachedProvider {
                url,
                metadata: metadata.clone(),
                fetched_at: now,
            });
        }
        Ok(metadata)
    }

    async fn jwks(&self, url: &str, now: DateTime<Utc>, force: bool) -> Result<JwkSet, OidcError> {
        if !force
            && let Ok(cache) = self.cache.lock()
            && let Some(cached) = &cache.jwks
            && cached.url == url
            && fresh(cached.fetched_at, now)
        {
            return Ok(cached.set.clone());
        }
        let value = self.transport().get_json(url).await.map_err(|error| {
            tracing::warn!(%error, "OIDC JWKS fetch failed");
            OidcError::ProviderUnavailable
        })?;
        let set: JwkSet =
            serde_json::from_value(value).map_err(|_| OidcError::ProviderUnavailable)?;
        if let Ok(mut cache) = self.cache.lock() {
            cache.jwks = Some(CachedJwks {
                url: url.to_owned(),
                set: set.clone(),
                fetched_at: now,
            });
        }
        Ok(set)
    }

    /// Builds the authorization redirect URL and the state to keep in the
    /// signed cookie (`UeberauthOidcc.Request.handle_request/2`).
    pub async fn begin_authorization(
        &self,
        cfg: &OidcConfig,
        provider: &str,
        redirect_uri: &str,
        now: DateTime<Utc>,
    ) -> Result<AuthorizationStart, OidcError> {
        if !cfg.configured() {
            return Err(OidcError::NotConfigured);
        }
        let client_id = cfg.client_id.as_deref().ok_or(OidcError::NotConfigured)?;
        let metadata = self.provider_metadata(cfg, now).await?;
        let state = base64url_random(16);
        let raw_nonce = random_bytes(32);
        let nonce = encode64(&Sha256::digest(&raw_nonce));
        let verifier = base64url_random(96);
        let challenge = encode64(&Sha256::digest(verifier.as_bytes()));
        let mut url = url::Url::parse(&metadata.authorization_endpoint)
            .map_err(|_| OidcError::ProviderUnavailable)?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", &cfg.scopes)
            .append_pair("state", &state)
            .append_pair("nonce", &nonce)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("response_mode", "query");
        Ok(AuthorizationStart {
            url: url.to_string(),
            state: OidcState {
                state,
                nonce,
                verifier,
                redirect_uri: redirect_uri.to_owned(),
                provider: provider.to_owned(),
            },
        })
    }

    /// Exchanges the code, verifies the ID token and fetches userinfo
    /// (`UeberauthOidcc.Callback.handle_callback/2`).
    #[expect(
        clippy::too_many_lines,
        reason = "mirrors the callback's validation sequence"
    )]
    pub async fn complete_authorization(
        &self,
        cfg: &OidcConfig,
        provider: &str,
        redirect_uri: &str,
        state: &OidcState,
        code: &str,
        now: DateTime<Utc>,
    ) -> Result<OidcLogin, OidcError> {
        if !cfg.configured() {
            return Err(OidcError::NotConfigured);
        }
        if state.provider != provider || state.redirect_uri != redirect_uri {
            return Err(OidcError::InvalidState);
        }
        let client_id = cfg.client_id.as_deref().ok_or(OidcError::NotConfigured)?;
        let client_secret = cfg
            .client_secret
            .as_deref()
            .ok_or(OidcError::NotConfigured)?;
        let metadata = self.provider_metadata(cfg, now).await?;
        let method = metadata.token_auth_method()?;
        let mut form = vec![
            ("grant_type".to_owned(), "authorization_code".to_owned()),
            ("code".to_owned(), code.to_owned()),
            ("redirect_uri".to_owned(), redirect_uri.to_owned()),
            ("code_verifier".to_owned(), state.verifier.clone()),
        ];
        let authorization = match method {
            TokenAuthMethod::ClientSecretPost => {
                form.push(("client_id".to_owned(), client_id.to_owned()));
                form.push(("client_secret".to_owned(), client_secret.to_owned()));
                None
            }
            TokenAuthMethod::ClientSecretBasic => Some(basic_auth_header(client_id, client_secret)),
        };
        let (status, body) = self
            .transport()
            .post_form(&metadata.token_endpoint, &form, authorization.as_deref())
            .await
            .map_err(|error| {
                tracing::warn!(%error, "OIDC token exchange failed");
                OidcError::ProviderUnavailable
            })?;
        if !(200..300).contains(&status) {
            tracing::warn!(status, "OIDC token endpoint refused the code");
            return Err(OidcError::token_endpoint_error(&body));
        }
        let token_object = body.as_object().ok_or(OidcError::TokenExchange)?;
        let id_token = token_object
            .get("id_token")
            .and_then(Value::as_str)
            .ok_or(OidcError::InvalidIdToken)?;
        let access_token = token_object
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or(OidcError::TokenExchange)?;
        let (id_claims, unsigned) = self
            .verify_id_token(cfg, &metadata, id_token, &state.nonce, now)
            .await?;
        if unsigned && metadata.userinfo_endpoint.is_none() {
            // `{:none_alg_used, token}` is only accepted when the userinfo
            // response then vouches for the subject.
            return Err(OidcError::InvalidIdToken);
        }
        let userinfo = match &metadata.userinfo_endpoint {
            Some(endpoint) => {
                let value = self
                    .transport()
                    .get_userinfo(endpoint, access_token)
                    .await
                    .map_err(|error| {
                        tracing::warn!(%error, "OIDC userinfo request failed");
                        OidcError::UserInfoFailed
                    })?;
                value
                    .as_object()
                    .cloned()
                    .ok_or(OidcError::UserInfoFailed)?
            }
            None => Map::new(),
        };
        // `Oidcc.Userinfo`: the userinfo `sub` must equal the ID token's
        // (`bad_subject`), which is what vouches for an unsigned token.
        if let Some(sub) = userinfo.get("sub").and_then(Value::as_str)
            && id_claims.get("sub").and_then(Value::as_str) != Some(sub)
        {
            return Err(OidcError::BadSubject);
        }
        if unsigned && !userinfo.contains_key("sub") {
            return Err(OidcError::BadSubject);
        }

        let mut merged = id_claims.clone();
        for (key, value) in &userinfo {
            merged.insert(key.clone(), value.clone());
        }
        let merged_str = |key: &str| merged.get(key).and_then(Value::as_str).map(str::to_owned);
        let sub = userinfo
            .get("sub")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                id_claims
                    .get("sub")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .filter(|sub| !sub.is_empty())
            .ok_or(OidcError::InvalidIdToken)?;
        let email = merged_str("email").and_then(empty_to_none);
        let name = merged_str("name");
        let display_name = match name {
            Some(name) => Some(name),
            None => email.clone(),
        }
        .and_then(empty_to_none);
        let avatar_url = merged_str("picture").and_then(empty_to_none);
        let preferred_username = blank_to_nil(merged_str("nickname").as_deref())
            .or_else(|| blank_to_nil(userinfo.get("preferred_username").and_then(Value::as_str)));
        let verified_source = if userinfo.contains_key("email") {
            &userinfo
        } else {
            &id_claims
        };
        let email_verified = verified_source.get("email_verified") == Some(&Value::Bool(true));
        let role = determine_role(&userinfo, cfg.default_role);
        Ok(OidcLogin {
            sub,
            attrs: OidcUserAttrs {
                email,
                display_name,
                avatar_url,
                role: role.as_str().to_owned(),
                preferred_username,
                email_verified,
                link_by_email: cfg.link_by_email,
            },
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "JWT key selection and claim validation mirror oidcc"
    )]
    async fn verify_id_token(
        &self,
        cfg: &OidcConfig,
        metadata: &ProviderMetadata,
        id_token: &str,
        expected_nonce: &str,
        now: DateTime<Utc>,
    ) -> Result<(Map<String, Value>, bool), OidcError> {
        use base64::Engine as _;
        let mut segments = id_token.split('.');
        let raw_header = segments
            .next()
            .and_then(|h| {
                base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .decode(h)
                    .ok()
            })
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .ok_or_else(|| OidcError::described_id_token(":invalid_jwt_token"))?;
        let alg_name = raw_header
            .get("alg")
            .and_then(Value::as_str)
            .ok_or_else(|| OidcError::described_id_token(":invalid_jwt_token"))?
            .to_owned();
        let listed = |alg: &str| metadata.id_token_signing_algs.iter().any(|a| a == alg);
        let mut unsigned = false;
        let claims = match alg_name.as_str() {
            // oidcc merges the client secret in as an `oct` key when the
            // provider lists an HMAC algorithm, and verifies against exactly
            // the provider's `id_token_signing_alg_values_supported`.
            hs @ ("HS256" | "HS384" | "HS512") => {
                if !listed(hs) {
                    return Err(OidcError::described_id_token("Invalid signature"));
                }
                let algorithm = match hs {
                    "HS256" => Algorithm::HS256,
                    "HS384" => Algorithm::HS384,
                    _ => Algorithm::HS512,
                };
                let secret = cfg
                    .client_secret
                    .as_deref()
                    .ok_or(OidcError::NotConfigured)?;
                let key = DecodingKey::from_secret(secret.as_bytes())
                    .map_err(|_| OidcError::described_id_token(":invalid_jwt_token"))?;
                let mut validation = Validation::new(algorithm);
                validation.validate_exp = false;
                validation.validate_nbf = false;
                validation.validate_aud = false;
                validation.required_spec_claims.clear();
                match jsonwebtoken::decode::<Value>(id_token, &key, &validation) {
                    Ok(token) => match token.claims {
                        Value::Object(claims) => claims,
                        _ => return Err(OidcError::described_id_token(":invalid_jwt_token")),
                    },
                    Err(_) => return Err(OidcError::described_id_token("Invalid signature")),
                }
            }
            // `{:none_alg_used, token}`: accepted only when the provider lists
            // `none`, and then only because the userinfo subject must match.
            "none" => {
                if !listed("none") {
                    return Err(OidcError::InvalidIdToken);
                }
                let (Some(payload), Some(signature), None) =
                    (segments.next(), segments.next(), segments.next())
                else {
                    return Err(OidcError::InvalidIdToken);
                };
                if !signature.is_empty() {
                    return Err(OidcError::InvalidIdToken);
                }
                unsigned = true;
                base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .decode(payload)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                    .and_then(|value| match value {
                        Value::Object(claims) => Some(claims),
                        _ => None,
                    })
                    .ok_or(OidcError::InvalidIdToken)?
            }
            _ => {
                let header = jsonwebtoken::decode_header(id_token)
                    .map_err(|_| OidcError::described_id_token(":invalid_jwt_token"))?;
                let allowed = matches!(
                    header.alg,
                    Algorithm::RS256
                        | Algorithm::RS384
                        | Algorithm::RS512
                        | Algorithm::ES256
                        | Algorithm::ES384
                        | Algorithm::PS256
                        | Algorithm::PS384
                        | Algorithm::PS512
                );
                if !allowed {
                    return Err(OidcError::described_id_token("Invalid signature"));
                }
                let decode_with = |set: &JwkSet| -> Option<Map<String, Value>> {
                    for jwk in &set.keys {
                        if let Some(kid) = header.kid.as_deref()
                            && let Some(key_id) = jwk.common.key_id.as_deref()
                            && key_id != kid
                        {
                            continue;
                        }
                        let Ok(key) = DecodingKey::from_jwk(jwk) else {
                            continue;
                        };
                        let mut validation = Validation::new(header.alg);
                        validation.validate_exp = false;
                        validation.validate_nbf = false;
                        validation.validate_aud = false;
                        validation.required_spec_claims.clear();
                        if let Ok(token) =
                            jsonwebtoken::decode::<Value>(id_token, &key, &validation)
                            && let Some(Value::Object(claims)) = Some(token.claims)
                        {
                            return Some(claims);
                        }
                    }
                    None
                };
                let jwks = self.jwks(&metadata.jwks_uri, now, false).await?;
                if let Some(claims) = decode_with(&jwks) {
                    claims
                } else {
                    let refreshed = self.jwks(&metadata.jwks_uri, now, true).await?;
                    decode_with(&refreshed)
                        .ok_or_else(|| OidcError::described_id_token("Invalid signature"))?
                }
            }
        };
        let client_id = cfg.client_id.as_deref().ok_or(OidcError::NotConfigured)?;
        let expected_issuer = elixir_inspect(&Value::String(metadata.issuer.clone()));
        if claims.get("iss").and_then(Value::as_str) != Some(metadata.issuer.as_str()) {
            return Err(OidcError::invalid_claim(
                "iss",
                &expected_issuer,
                claims.get("iss"),
            ));
        }
        for claim in ["iss", "sub", "aud", "exp", "iat"] {
            if !claims.contains_key(claim) {
                return Err(OidcError::missing_claim(claim));
            }
        }
        if claims
            .get("sub")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        {
            return Err(OidcError::InvalidIdToken);
        }
        let audience = claims
            .get("aud")
            .ok_or_else(|| OidcError::missing_claim("aud"))?;
        let aud_ok = match audience {
            Value::String(aud) => aud == client_id,
            Value::Array(list) => list.iter().any(|a| a.as_str() == Some(client_id)),
            _ => false,
        };
        if !aud_ok {
            return Err(OidcError::invalid_claim(
                "aud",
                &elixir_inspect(&Value::String(client_id.to_owned())),
                Some(audience),
            ));
        }
        let exp = claims
            .get("exp")
            .and_then(Value::as_i64)
            .ok_or_else(|| OidcError::missing_claim("exp"))?;
        if now.timestamp() > exp {
            return Err(OidcError::described_id_token(":token_expired"));
        }
        if let Some(nbf) = claims.get("nbf").and_then(Value::as_i64)
            && now.timestamp() < nbf
        {
            return Err(OidcError::described_id_token(":token_not_yet_valid"));
        }
        if claims.get("nonce").and_then(Value::as_str) != Some(expected_nonce) {
            return Err(OidcError::invalid_claim(
                "nonce",
                &elixir_inspect(&Value::String(expected_nonce.to_owned())),
                claims.get("nonce"),
            ));
        }
        if let Some(azp) = claims.get("azp")
            && azp.as_str() != Some(client_id)
        {
            let expected = elixir_inspect(&Value::Array(vec![Value::String(client_id.to_owned())]));
            return Err(OidcError::invalid_claim("azp", &expected, Some(azp)));
        }
        Ok((claims, unsigned))
    }
}

fn empty_to_none(value: String) -> Option<String> {
    if value.is_empty() { None } else { Some(value) }
}

fn blank_to_nil(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn determine_role(userinfo: &Map<String, Value>, default_role: Role) -> Role {
    let has = |key: &str, value: &str| {
        userinfo
            .get(key)
            .and_then(Value::as_array)
            .is_some_and(|list| list.iter().any(|v| v.as_str() == Some(value)))
    };
    if has("roles", "admin") || has("groups", "administrators") {
        Role::Admin
    } else if has("roles", "user") || has("groups", "users") {
        Role::User
    } else if has("roles", "readonly") || has("groups", "readers") {
        Role::Readonly
    } else {
        default_role
    }
}

fn is_unique_on(err: &sea_orm::DbErr, needle: &str) -> bool {
    matches!(
        err.sql_err(),
        Some(SqlErr::UniqueConstraintViolation(message)) if message.contains(needle)
    )
}

fn is_unique_error(err: &DbError, needle: &str) -> bool {
    match err {
        DbError::Query(inner) => is_unique_on(inner, needle),
        _ => false,
    }
}

fn derive_tier(attrs: &OidcUserAttrs, oidc_sub: &str) -> Option<(u8, &'static str, String)> {
    if let Some(idp) = slugify(attrs.preferred_username.as_deref()) {
        return Some((3, "idp", idp));
    }
    if let Some(email) = attrs.email.as_deref() {
        let local = email.split('@').next().unwrap_or(email);
        if let Some(slug) = slugify(Some(local)) {
            return Some((2, "email", slug));
        }
    }
    let sub = format!("oidc-{}", oidc_sub.chars().take(8).collect::<String>());
    slugify(Some(&sub)).map(|slug| (1, "sub", slug))
}

/// `UsernameSource.slugify/1`.
fn slugify(value: Option<&str>) -> Option<String> {
    let value = value?;
    let non_alnum = Regex::new(r"[^a-z0-9._-]+").ok()?;
    let repeats = Regex::new(r"[-._]{2,}").ok()?;
    let lower = value.to_lowercase();
    let replaced = non_alnum.replace_all(&lower, "-");
    let collapsed = repeats.replace_all(&replaced, "-");
    let trimmed = collapsed.trim_matches(|c| matches!(c, '-' | '.' | '_'));
    let cut: String = trimmed.chars().take(50).collect();
    let trimmed = cut.trim_end_matches(['-', '.', '_']);
    if trimmed.is_empty() || trimmed.chars().count() < 3 {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn rank(source: Option<&str>) -> u8 {
    match source {
        Some("idp") => 3,
        Some("email") => 2,
        Some("sub") => 1,
        _ => 0,
    }
}

fn should_upgrade(username: Option<&str>, stored_source: Option<&str>, tier: u8) -> bool {
    let blank = username.is_none_or(|u| u.trim().is_empty());
    if blank {
        return true;
    }
    if stored_source.is_none() {
        return false;
    }
    tier > rank(stored_source)
}

fn suffixed(slug: &str, attempt: u32) -> String {
    if attempt == 1 {
        return slug.to_owned();
    }
    let suffix = format!("-{attempt}");
    let keep = 50usize.saturating_sub(suffix.chars().count());
    let base: String = slug.chars().take(keep).collect();
    format!("{base}{suffix}")
}

fn is_unique_username(err: &DbError) -> bool {
    is_unique_error(err, "username")
}

enum Claimed {
    Linked,
    AlreadyLinked,
}

impl Accounts {
    async fn user_row_by_oidc(
        &self,
        oidc_sub: &str,
        oidc_issuer: &str,
    ) -> Result<Option<users::Model>, AccountsError> {
        Ok(users::Entity::find()
            .filter(users::Column::OidcSub.eq(oidc_sub))
            .filter(users::Column::OidcIssuer.eq(oidc_issuer))
            .one(self.db.conn())
            .await?)
    }

    /// One user by OIDC identity, if linked.
    pub async fn get_user_by_oidc(
        &self,
        oidc_sub: &str,
        oidc_issuer: &str,
    ) -> Result<Option<User>, AccountsError> {
        Ok(self
            .user_row_by_oidc(oidc_sub, oidc_issuer)
            .await?
            .map(to_user))
    }

    /// `Accounts.upsert_user_from_oidc/3`: finds, auto-links (when enabled and
    /// the `IdP` verified the email), links, or creates the user, refreshing
    /// claims from the `IdP`. Existing accounts keep their role.
    pub async fn upsert_user_from_oidc(
        &self,
        oidc_sub: &str,
        oidc_issuer: &str,
        attrs: OidcUserAttrs,
    ) -> Result<User, OidcError> {
        let row = if let Some(user) = self.user_row_by_oidc(oidc_sub, oidc_issuer).await? {
            self.update_from_oidc_claims(user, &attrs).await?
        } else if let Some(target) = self.email_link_target(&attrs).await? {
            let linked = self.link_oidc_row(target, oidc_sub, oidc_issuer).await?;
            self.update_from_oidc_claims(linked, &attrs).await?
        } else {
            self.insert_oidc_user(oidc_sub, oidc_issuer, &attrs).await?
        };
        let named = self
            .apply_derived_username(row, oidc_sub, &attrs)
            .await
            .map_err(OidcError::from)?;
        Ok(to_user(named))
    }

    async fn email_link_target(
        &self,
        attrs: &OidcUserAttrs,
    ) -> Result<Option<users::Model>, OidcError> {
        if !attrs.link_by_email || !attrs.email_verified {
            return Ok(None);
        }
        let Some(email) = attrs.email.as_deref().filter(|e| !e.is_empty()) else {
            return Ok(None);
        };
        let lowered = email.to_lowercase();
        let matches = users::Entity::find()
            .filter(Expr::expr(Func::lower(Expr::col(users::Column::Email))).eq(lowered))
            .all(self.db.conn())
            .await?;
        Ok(match matches.as_slice() {
            [user] if user.oidc_sub.is_none() => Some(user.clone()),
            _ => None,
        })
    }

    async fn insert_oidc_user(
        &self,
        oidc_sub: &str,
        oidc_issuer: &str,
        attrs: &OidcUserAttrs,
    ) -> Result<users::Model, OidcError> {
        if oidc_sub.trim().is_empty() {
            return Err(OidcError::Invalid {
                field: "oidc_sub".to_owned(),
                message: "can't be blank".to_owned(),
            });
        }
        if oidc_issuer.trim().is_empty() {
            return Err(OidcError::Invalid {
                field: "oidc_issuer".to_owned(),
                message: "can't be blank".to_owned(),
            });
        }
        let email = attrs
            .email
            .as_deref()
            .and_then(|e| empty_to_none(e.to_owned()));
        if let Some(email) = &email
            && !valid_email(email)
        {
            return Err(OidcError::Invalid {
                field: "email".to_owned(),
                message: "must be a valid email".to_owned(),
            });
        }
        let admin_exists = users::Entity::find()
            .filter(users::Column::Role.eq(Role::Admin.as_str()))
            .one(self.db.conn())
            .await?
            .is_some();
        let role = if admin_exists {
            Role::parse(&attrs.role).ok_or_else(|| OidcError::Invalid {
                field: "role".to_owned(),
                message: "is invalid".to_owned(),
            })?
        } else {
            tracing::info!(
                email = attrs.email.as_deref().unwrap_or("unknown"),
                "Auto-promoting first OIDC user to admin"
            );
            Role::Admin
        };
        let now = self.now();
        let model = users::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            username: Set(None),
            email: Set(email),
            password_hash: Set(None),
            oidc_sub: Set(Some(oidc_sub.to_owned())),
            oidc_issuer: Set(Some(oidc_issuer.to_owned())),
            role: Set(role.as_str().to_owned()),
            display_name: Set(attrs
                .display_name
                .as_deref()
                .and_then(|v| empty_to_none(v.to_owned()))),
            avatar_url: Set(attrs
                .avatar_url
                .as_deref()
                .and_then(|v| empty_to_none(v.to_owned()))),
            last_login_at: Set(None),
            inserted_at: Set(now),
            updated_at: Set(now),
            username_source: Set(None),
            totp_secret_encrypted: Set(None),
            totp_enabled_at: Set(None),
            totp_last_used_at: Set(None),
        };
        let inserted = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let user = model.insert(txn).await?;
                    insert_pending(txn, user.id.0, now).await?;
                    Ok(user)
                })
            })
            .await;
        match inserted {
            Ok(user) => Ok(user),
            Err(err) if is_unique_error(&err, "email") => Err(OidcError::EmailTaken),
            Err(err) => Err(OidcError::Db(err)),
        }
    }

    async fn update_from_oidc_claims(
        &self,
        user: users::Model,
        attrs: &OidcUserAttrs,
    ) -> Result<users::Model, OidcError> {
        let email = attrs
            .email
            .as_deref()
            .and_then(|e| empty_to_none(e.to_owned()));
        if let Some(email) = &email
            && !valid_email(email)
        {
            return Err(OidcError::Invalid {
                field: "email".to_owned(),
                message: "must be a valid email".to_owned(),
            });
        }
        let display_name = attrs
            .display_name
            .as_deref()
            .and_then(|v| empty_to_none(v.to_owned()));
        let avatar_url = attrs
            .avatar_url
            .as_deref()
            .and_then(|v| empty_to_none(v.to_owned()));
        let mut keep_email = true;
        if let Some(email) = &email {
            let taken = users::Entity::find()
                .filter(users::Column::Email.eq(email.as_str()))
                .filter(users::Column::Id.ne(user.id))
                .one(self.db.conn())
                .await?
                .is_some();
            if taken {
                keep_email = false;
                tracing::info!(
                    user_id = %user.id.0,
                    "Kept the local email: the SSO email belongs to another account"
                );
            }
        }
        let now = self.now();
        let mut active = user.clone().into_active_model();
        if keep_email {
            active.email = Set(email.clone());
        }
        active.display_name = Set(display_name.clone());
        active.avatar_url = Set(avatar_url.clone());
        active.updated_at = Set(now);
        match active.update(self.db.conn()).await {
            Ok(model) => Ok(model),
            Err(err) if keep_email && email.is_some() && is_unique_on(&err, "email") => {
                tracing::info!(
                    user_id = %user.id.0,
                    "Kept the local email: the SSO email belongs to another account"
                );
                let fresh = users::Entity::find_by_id(user.id)
                    .one(self.db.conn())
                    .await?
                    .ok_or(OidcError::NotFound)?;
                let mut active = fresh.into_active_model();
                active.display_name = Set(display_name);
                active.avatar_url = Set(avatar_url);
                active.updated_at = Set(now);
                Ok(active.update(self.db.conn()).await?)
            }
            Err(err) => Err(OidcError::from(err)),
        }
    }

    async fn apply_derived_username(
        &self,
        user: users::Model,
        oidc_sub: &str,
        attrs: &OidcUserAttrs,
    ) -> Result<users::Model, AccountsError> {
        let Some((tier, tier_name, slug)) = derive_tier(attrs, oidc_sub) else {
            tracing::warn!(
                user_id = %user.id.0,
                "Could not derive or claim a username for user"
            );
            return Ok(user);
        };
        if !should_upgrade(
            user.username.as_deref(),
            user.username_source.as_deref(),
            tier,
        ) {
            return Ok(user);
        }
        if let Some(updated) = self.claim_username(&user, tier_name, &slug).await {
            Ok(updated)
        } else {
            tracing::warn!(
                user_id = %user.id.0,
                "Could not derive or claim a username for user"
            );
            Ok(user)
        }
    }

    async fn claim_username(
        &self,
        user: &users::Model,
        tier_name: &str,
        slug: &str,
    ) -> Option<users::Model> {
        for attempt in 1..=50u32 {
            let candidate = suffixed(slug, attempt);
            let taken = users::Entity::find()
                .filter(users::Column::Id.ne(user.id))
                .filter(
                    Expr::expr(Func::lower(Expr::col(users::Column::Username)))
                        .eq(candidate.to_lowercase()),
                )
                .one(self.db.conn())
                .await;
            match taken {
                Err(error) => {
                    tracing::warn!(%error, "claim_username pre-check failed");
                    return None;
                }
                Ok(Some(_)) => continue,
                Ok(None) => {}
            }
            let mut active = user.clone().into_active_model();
            active.username = Set(Some(candidate));
            active.username_source = Set(Some(tier_name.to_owned()));
            active.updated_at = Set(self.now());
            match active.update(self.db.conn()).await {
                Ok(updated) => return Some(updated),
                Err(error) => {
                    let mapped = DbError::Query(error);
                    if is_unique_username(&mapped) {
                        continue;
                    }
                    tracing::warn!(%mapped, "claim_username update failed");
                    return None;
                }
            }
        }
        None
    }

    /// `Accounts.link_oidc_identity/3`: attaches an identity to an existing
    /// account, never merging two accounts.
    pub async fn link_oidc_identity(
        &self,
        user_id: Uuid,
        oidc_sub: &str,
        oidc_issuer: &str,
    ) -> Result<User, OidcError> {
        let user = users::Entity::find_by_id(DbUuid(user_id))
            .one(self.db.conn())
            .await?
            .ok_or(OidcError::NotFound)?;
        let linked = self.link_oidc_row(user, oidc_sub, oidc_issuer).await?;
        Ok(to_user(linked))
    }

    async fn link_oidc_row(
        &self,
        user: users::Model,
        oidc_sub: &str,
        oidc_issuer: &str,
    ) -> Result<users::Model, OidcError> {
        if user.oidc_sub.is_some() {
            return Err(OidcError::AlreadyLinked);
        }
        if let Some(other) = self.user_row_by_oidc(oidc_sub, oidc_issuer).await?
            && other.id != user.id
        {
            return Err(OidcError::IdentityTaken);
        }
        let user_id = user.id;
        let now = self.now();
        let sub = oidc_sub.to_owned();
        let issuer = oidc_issuer.to_owned();
        let claimed = self
            .db
            .write_txn(|txn| {
                Box::pin(async move {
                    let updated = users::Entity::update_many()
                        .col_expr(users::Column::UpdatedAt, Expr::value(now))
                        .filter(users::Column::Id.eq(user_id))
                        .filter(users::Column::OidcSub.is_null())
                        .exec(txn)
                        .await?;
                    if updated.rows_affected != 1 {
                        return Ok(Claimed::AlreadyLinked);
                    }
                    users::Entity::update_many()
                        .col_expr(users::Column::OidcSub, Expr::value(sub))
                        .col_expr(users::Column::OidcIssuer, Expr::value(issuer))
                        .filter(users::Column::Id.eq(user_id))
                        .exec(txn)
                        .await?;
                    Ok(Claimed::Linked)
                })
            })
            .await;
        match claimed {
            Ok(Claimed::AlreadyLinked) => Err(OidcError::AlreadyLinked),
            Ok(Claimed::Linked) => {
                tracing::info!(user_id = %user_id.0, issuer = oidc_issuer, "Linked OIDC identity to user");
                users::Entity::find_by_id(user_id)
                    .one(self.db.conn())
                    .await?
                    .ok_or(OidcError::NotFound)
            }
            Err(err) if is_unique_error(&err, "oidc_sub") => Err(OidcError::IdentityTaken),
            Err(err) => Err(OidcError::Db(err)),
        }
    }

    /// `Accounts.oidc_unlink_blocker/1`.
    pub async fn oidc_unlink_blocker(
        &self,
        user_id: Uuid,
        local_enabled: bool,
    ) -> Result<Option<OidcUnlinkBlocker>, OidcError> {
        let user = users::Entity::find_by_id(DbUuid(user_id))
            .one(self.db.conn())
            .await?
            .ok_or(OidcError::NotFound)?;
        if user.oidc_sub.is_none() {
            return Ok(Some(OidcUnlinkBlocker::NotLinked));
        }
        if !local_enabled {
            return Ok(Some(OidcUnlinkBlocker::LocalAuthDisabled));
        }
        let has_passkey = crate::entities::user_passkeys::Entity::find()
            .filter(crate::entities::user_passkeys::Column::UserId.eq(user_id))
            .one(self.db.conn())
            .await?
            .is_some();
        if user.password_hash.is_some() || has_passkey {
            Ok(None)
        } else {
            Ok(Some(OidcUnlinkBlocker::NoLocalCredential))
        }
    }

    /// `Accounts.unlink_oidc_identity/1`: clears the identity unless that
    /// would leave no way to sign in.
    pub async fn unlink_oidc_identity(
        &self,
        user_id: Uuid,
        local_enabled: bool,
    ) -> Result<User, OidcError> {
        match self.oidc_unlink_blocker(user_id, local_enabled).await? {
            Some(OidcUnlinkBlocker::NotLinked) => return Err(OidcError::NotLinked),
            Some(OidcUnlinkBlocker::LocalAuthDisabled) => return Err(OidcError::LocalAuthDisabled),
            Some(OidcUnlinkBlocker::NoLocalCredential) => {
                return Err(OidcError::NoLocalCredential);
            }
            None => {}
        }
        let result = users::Entity::update_many()
            .col_expr(users::Column::OidcSub, Expr::value(Option::<String>::None))
            .col_expr(
                users::Column::OidcIssuer,
                Expr::value(Option::<String>::None),
            )
            .col_expr(users::Column::UpdatedAt, Expr::value(self.now()))
            .filter(users::Column::Id.eq(DbUuid(user_id)))
            .exec(self.db.conn())
            .await?;
        if result.rows_affected == 0 {
            return Err(OidcError::NotFound);
        }
        tracing::info!(user_id = %user_id, "Unlinked OIDC identity from user");
        users::Entity::find_by_id(DbUuid(user_id))
            .one(self.db.conn())
            .await?
            .map(to_user)
            .ok_or(OidcError::NotFound)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logged_urls_hold_no_credentials() {
        assert_eq!(
            loggable("https://user:hunter2@id.example.test/realm?key=hunter2#x"),
            "https://id.example.test/realm"
        );
        // Without a trailing slash added.
        assert_eq!(
            loggable("https://id.example.test"),
            "https://id.example.test"
        );
        assert_eq!(loggable("hunter2"), "(not a URL)");
    }

    #[test]
    fn username_slugs_match_elixir() {
        assert_eq!(slugify(Some("Tonix")), Some("tonix".to_owned()));
        assert_eq!(slugify(Some("Robin Vega")), Some("robin-vega".to_owned()));
        assert_eq!(slugify(Some("a")), None);
        assert_eq!(slugify(Some("!!!")), None);
        assert_eq!(suffixed("tonix", 2), "tonix-2");
        assert_eq!(suffixed(&"a".repeat(50), 2).chars().count(), 50);
        assert!(should_upgrade(None, None, 2));
        assert!(should_upgrade(Some("  "), Some("sub"), 2));
        assert!(!should_upgrade(Some("chosen"), None, 3));
        assert!(should_upgrade(Some("robin"), Some("email"), 3));
        assert!(!should_upgrade(Some("tonix"), Some("idp"), 2));
    }

    #[test]
    fn role_claims_and_email_verification_match_elixir() {
        let mut userinfo = Map::new();
        userinfo.insert("groups".into(), serde_json::json!(["users"]));
        assert_eq!(determine_role(&userinfo, Role::Guest), Role::User);
        userinfo.insert("roles".into(), serde_json::json!(["admin"]));
        assert_eq!(determine_role(&userinfo, Role::Guest), Role::Admin);
        assert_eq!(determine_role(&Map::new(), Role::Readonly), Role::Readonly);
    }
}

//! OIDC configuration, discovery/PKCE flow, callback, identity linking and
//! the browser routes.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::struct_excessive_bools,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use common::{App, b64, backends_or_sqlite, fx};
use mydia_accounts::crypto::jwt::Issuer;
use mydia_accounts::entities::{user_preferences, users};
use mydia_accounts::oidc::{
    OidcConfig, OidcHttpError, OidcTransport, OidcUnlinkBlocker, OidcUserAttrs,
};
use mydia_accounts::{Accounts, NewUser, OidcError};
use mydia_core::auth::Role;
use mydia_core::clock::{Clock, FixedClock};
use mydia_db::harness::TestDb;
use mydia_events::EventBus;
use mydia_http::ListenerOrigin;
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{SigningKey, VerifyingKey};
use p256::elliptic_curve::Generate as _;
use sea_orm::{EntityTrait as _, PaginatorTrait as _};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use std::sync::Arc as StdArc;
use uuid::Uuid;

struct IdpState {
    discovery_calls: usize,
    jwks_calls: usize,
    token_calls: usize,
    userinfo_calls: usize,
    token_forms: Vec<HashMap<String, String>>,
    token_authorizations: Vec<Option<String>>,
    auth_methods: Value,
    userinfo_token: Option<String>,
    nonce: Option<String>,
    now: i64,
    claims: Map<String, Value>,
    userinfo: Value,
    userinfo_failure: bool,
    token_status: u16,
    token_error_body: Option<Value>,
    alg_none: bool,
    /// Sign the ID token with the client secret (`HS256`, `HS384`, `HS512`).
    hmac_alg: Option<(jsonwebtoken::Algorithm, &'static str)>,
    /// The discovery document's `id_token_signing_alg_values_supported`.
    id_token_algs: Option<Value>,
    kid: String,
    discovery_failure: bool,
    jwks_failure: bool,
}

struct FakeIdp {
    issuer: String,
    signing: SigningKey,
    state: Mutex<IdpState>,
}

impl FakeIdp {
    fn new(issuer: &str) -> Arc<Self> {
        Arc::new(Self {
            issuer: issuer.to_owned(),
            signing: SigningKey::generate(),
            state: Mutex::new(IdpState {
                discovery_calls: 0,
                jwks_calls: 0,
                token_calls: 0,
                userinfo_calls: 0,
                token_forms: Vec::new(),
                token_authorizations: Vec::new(),
                auth_methods: json!(["client_secret_basic", "client_secret_post"]),
                userinfo_token: None,
                nonce: None,
                now: 0,
                claims: Map::new(),
                userinfo: json!({}),
                userinfo_failure: false,
                token_status: 200,
                token_error_body: None,
                alg_none: false,
                hmac_alg: None,
                id_token_algs: None,
                kid: "test-key".to_owned(),
                discovery_failure: false,
                jwks_failure: false,
            }),
        })
    }

    fn issuer(&self) -> &str {
        &self.issuer
    }

    fn discovery_url(&self) -> String {
        format!("{}/.well-known/openid-configuration", self.issuer)
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "test helper takes json! literals"
    )]
    fn prepare(&self, nonce: &str, now: i64, overrides: Value) {
        let mut state = self.state.lock().unwrap();
        state.nonce = Some(nonce.to_owned());
        state.now = now;
        let mut claims = Map::new();
        claims.insert("iss".into(), Value::from(self.issuer.clone()));
        claims.insert("sub".into(), Value::from("sub-1"));
        claims.insert("aud".into(), Value::from("mydia-client"));
        claims.insert("exp".into(), Value::from(now + 300));
        claims.insert("iat".into(), Value::from(now));
        claims.insert("nonce".into(), Value::from(nonce.to_owned()));
        if let Some(overrides) = overrides.as_object() {
            for (key, value) in overrides {
                claims.insert(key.clone(), value.clone());
            }
        }
        state.claims = claims;
        state.alg_none = false;
        state.hmac_alg = None;
        state.token_status = 200;
        state.token_error_body = None;
        state.userinfo = json!({});
        state.userinfo_failure = false;
    }

    fn set_userinfo(&self, value: Value) {
        self.state.lock().unwrap().userinfo = value;
    }

    fn set_userinfo_failure(&self) {
        self.state.lock().unwrap().userinfo_failure = true;
    }

    fn set_token_status(&self, status: u16) {
        self.state.lock().unwrap().token_status = status;
    }

    fn set_token_error(&self, body: Value) {
        self.state.lock().unwrap().token_error_body = Some(body);
    }

    fn set_alg_none(&self) {
        self.state.lock().unwrap().alg_none = true;
    }

    fn set_hmac(&self, alg: jsonwebtoken::Algorithm) {
        self.set_hmac_with_secret(alg, "secret");
    }

    fn set_hmac_with_secret(&self, alg: jsonwebtoken::Algorithm, secret: &'static str) {
        self.state.lock().unwrap().hmac_alg = Some((alg, secret));
    }

    fn set_id_token_algs(&self, algs: Value) {
        self.state.lock().unwrap().id_token_algs = Some(algs);
    }

    fn set_discovery_failure(&self) {
        self.state.lock().unwrap().discovery_failure = true;
    }

    fn set_jwks_failure(&self) {
        self.state.lock().unwrap().jwks_failure = true;
    }

    fn set_auth_methods(&self, methods: Value) {
        self.state.lock().unwrap().auth_methods = methods;
    }

    fn token_authorizations(&self) -> Vec<Option<String>> {
        self.state.lock().unwrap().token_authorizations.clone()
    }

    fn discovery_calls(&self) -> usize {
        self.state.lock().unwrap().discovery_calls
    }

    fn jwks_calls(&self) -> usize {
        self.state.lock().unwrap().jwks_calls
    }

    fn token_calls(&self) -> usize {
        self.state.lock().unwrap().token_calls
    }

    fn userinfo_calls(&self) -> usize {
        self.state.lock().unwrap().userinfo_calls
    }

    fn token_forms(&self) -> Vec<HashMap<String, String>> {
        self.state.lock().unwrap().token_forms.clone()
    }

    fn userinfo_token(&self) -> Option<String> {
        self.state.lock().unwrap().userinfo_token.clone()
    }

    fn id_token(&self, state: &IdpState) -> String {
        if let Some((alg, secret)) = state.hmac_alg {
            return jsonwebtoken::encode(
                &jsonwebtoken::Header::new(alg),
                &Value::Object(state.claims.clone()),
                &jsonwebtoken::EncodingKey::from_secret(secret.as_bytes()).unwrap(),
            )
            .unwrap();
        }
        let header = json!({
            "alg": if state.alg_none { "none" } else { "ES256" },
            "typ": "JWT",
            "kid": state.kid,
        });
        let header = b64(header.to_string().as_bytes());
        let payload = b64(Value::Object(state.claims.clone()).to_string().as_bytes());
        let signing_input = format!("{header}.{payload}");
        if state.alg_none {
            return format!("{signing_input}.");
        }
        let signature: p256::ecdsa::Signature = self.signing.sign(signing_input.as_bytes());
        format!("{signing_input}.{}", b64(signature.to_bytes().as_slice()))
    }

    fn jwks(&self) -> Value {
        let verifying: VerifyingKey = *self.signing.verifying_key();
        let point = verifying.to_sec1_point(false);
        let bytes = point.as_bytes();
        let state = self.state.lock().unwrap();
        json!({
            "keys": [{
                "kty": "EC",
                "crv": "P-256",
                "kid": state.kid,
                "use": "sig",
                "alg": "ES256",
                "x": b64(&bytes[1..33]),
                "y": b64(&bytes[33..65]),
            }]
        })
    }
}

#[async_trait]
impl OidcTransport for FakeIdp {
    async fn get_json(&self, url: &str) -> Result<Value, OidcHttpError> {
        if url == self.discovery_url() {
            let mut state = self.state.lock().unwrap();
            state.discovery_calls += 1;
            if state.discovery_failure {
                return Err(OidcHttpError::Status(503));
            }
            let issuer = self.issuer.clone();
            let mut discovery = json!({
                "issuer": issuer,
                "authorization_endpoint": format!("{issuer}/authorize"),
                "token_endpoint": format!("{issuer}/token"),
                "jwks_uri": format!("{issuer}/jwks"),
                "userinfo_endpoint": format!("{issuer}/userinfo"),
            });
            let methods = state.auth_methods.clone();
            if let Some(algs) = state.id_token_algs.clone() {
                discovery["id_token_signing_alg_values_supported"] = algs;
            }
            drop(state);
            if !methods.is_null() {
                discovery["token_endpoint_auth_methods_supported"] = methods;
            }
            return Ok(discovery);
        }
        if url == format!("{}/jwks", self.issuer) {
            {
                let mut state = self.state.lock().unwrap();
                state.jwks_calls += 1;
                if state.jwks_failure {
                    return Err(OidcHttpError::Status(503));
                }
            }
            return Ok(self.jwks());
        }
        Err(OidcHttpError::Status(404))
    }

    async fn post_form(
        &self,
        url: &str,
        form: &[(String, String)],
        authorization: Option<&str>,
    ) -> Result<(u16, Value), OidcHttpError> {
        if url != format!("{}/token", self.issuer) {
            return Err(OidcHttpError::Status(404));
        }
        let mut state = self.state.lock().unwrap();
        state.token_calls += 1;
        state.token_forms.push(form.iter().cloned().collect());
        state
            .token_authorizations
            .push(authorization.map(str::to_owned));
        if state.token_status != 200 {
            let body = state
                .token_error_body
                .clone()
                .unwrap_or_else(|| json!({"error": "invalid_grant"}));
            return Ok((state.token_status, body));
        }
        let id_token = self.id_token(&state);
        Ok((
            200,
            json!({
                "access_token": "access-1",
                "token_type": "Bearer",
                "expires_in": 300,
                "id_token": id_token,
            }),
        ))
    }

    async fn get_userinfo(&self, url: &str, access_token: &str) -> Result<Value, OidcHttpError> {
        if url != format!("{}/userinfo", self.issuer) {
            return Err(OidcHttpError::Status(404));
        }
        let mut state = self.state.lock().unwrap();
        state.userinfo_calls += 1;
        state.userinfo_token = Some(access_token.to_owned());
        if state.userinfo_failure {
            return Err(OidcHttpError::Status(500));
        }
        Ok(state.userinfo.clone())
    }
}

fn oidc_env(idp: &FakeIdp, extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut env = vec![
        ("OIDC_ENABLED".to_owned(), "true".to_owned()),
        ("OIDC_ISSUER".to_owned(), idp.issuer().to_owned()),
        ("OIDC_CLIENT_ID".to_owned(), "mydia-client".to_owned()),
        ("OIDC_CLIENT_SECRET".to_owned(), "secret".to_owned()),
        (
            "OIDC_REDIRECT_URI".to_owned(),
            "http://localhost:4000/auth/oidc/callback".to_owned(),
        ),
    ];
    for (k, v) in extra {
        if let Some(entry) = env.iter_mut().find(|(key, _)| key == k) {
            (*v).clone_into(&mut entry.1);
        } else {
            env.push(((*k).to_owned(), (*v).to_owned()));
        }
    }
    env
}

async fn oidc_app(backend: mydia_db::Backend, idp: Arc<FakeIdp>, extra: &[(&str, &str)]) -> App {
    let env = oidc_env(&idp, extra);
    let refs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let transport: Arc<dyn OidcTransport> = idp;
    App::with_env(backend, &refs, move |services| {
        services.insert::<dyn OidcTransport>(transport).unwrap();
    })
    .await
}

struct Started {
    location: String,
    params: HashMap<String, String>,
    cookie: String,
}

async fn start_oidc(app: &App) -> Started {
    let res = app.get("/auth/oidc", None).await;
    assert_eq!(res.status, StatusCode::FOUND, "{}", res.body);
    let location = res.location().to_owned();
    let url = url::Url::parse(&location).unwrap();
    let params: HashMap<String, String> = url.query_pairs().into_owned().collect();
    let cookie = res.cookie("mydia_oidc_state").unwrap();
    assert!(
        res.set_cookie("mydia_oidc_state")
            .unwrap()
            .contains("Max-Age=600")
    );
    Started {
        location,
        params,
        cookie,
    }
}

async fn callback(app: &App, started: &Started, cookie: Option<&str>, code: &str) -> common::Resp {
    let uri = format!(
        "/auth/oidc/callback?code={}&state={}",
        code, started.params["state"]
    );
    let cookie = match cookie {
        Some(cookie) => cookie.to_owned(),
        None => started.cookie.clone(),
    };
    app.get(&uri, Some(&cookie)).await
}

fn user_attrs(role: &str, email: Option<&str>, verified: bool, link: bool) -> OidcUserAttrs {
    OidcUserAttrs {
        email: email.map(str::to_owned),
        display_name: Some("Fictional Person".to_owned()),
        avatar_url: None,
        role: role.to_owned(),
        preferred_username: None,
        email_verified: verified,
        link_by_email: link,
    }
}

fn signed_session(app: &App, user_id: Uuid) -> String {
    let issuer = Issuer::new(fx("jwt_secret").as_bytes());
    let token = issuer.issue(user_id, Map::new(), app.clock.now()).0;
    format!("mydia_session={token}")
}

fn browser_post(
    app: &App,
    method: &str,
    uri: &str,
    cookie: &str,
) -> impl Future<Output = common::Resp> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("origin", "http://localhost:4000")
        .header(header::COOKIE, cookie);
    if method == "POST" {
        builder = builder.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    }
    let req = builder.body(Body::empty()).unwrap();
    let app = app.router.clone();
    async move { app_clone_send(app, req).await }
}

async fn app_clone_send(router: axum::Router, req: Request<Body>) -> common::Resp {
    let res = tower::ServiceExt::oneshot(router, req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    common::Resp {
        status,
        headers,
        body,
    }
}

#[tokio::test]
async fn oidc_settings_are_read_from_the_environment() {
    let idp = FakeIdp::new("https://idp.example.test");
    let app = oidc_app(
        mydia_db::Backend::Sqlite,
        idp.clone(),
        &[
            ("OIDC_SCOPES", "openid email"),
            ("OIDC_LINK_BY_EMAIL", "true"),
            ("OIDC_DEFAULT_ROLE", "readonly"),
        ],
    )
    .await;
    let cfg = OidcConfig::from_config(&app.state.config.current());
    assert!(cfg.enabled);
    assert_eq!(cfg.issuer.as_deref(), Some("https://idp.example.test"));
    assert_eq!(cfg.client_id.as_deref(), Some("mydia-client"));
    assert_eq!(cfg.client_secret.as_deref(), Some("secret"));
    assert_eq!(
        cfg.redirect_uri.as_deref(),
        Some("http://localhost:4000/auth/oidc/callback")
    );
    assert_eq!(cfg.scopes, "openid email");
    assert!(cfg.link_by_email);
    assert_eq!(cfg.default_role, Role::Readonly);
    assert!(cfg.configured());

    // The legacy discovery document URI alias: issuer is derived by stripping
    // the well-known suffix and the document is fetched and validated against
    // it.
    let discovery = idp.discovery_url();
    let discovery_app = oidc_app(
        mydia_db::Backend::Sqlite,
        idp.clone(),
        &[
            ("OIDC_ISSUER", ""),
            ("OIDC_DISCOVERY_DOCUMENT_URI", discovery.as_str()),
        ],
    )
    .await;
    let discovery_cfg = OidcConfig::from_config(&discovery_app.state.config.current());
    assert!(discovery_cfg.issuer.is_none());
    assert_eq!(
        discovery_cfg.discovery_document_uri.as_deref(),
        Some(discovery.as_str())
    );
    assert_eq!(
        discovery_cfg.expected_issuer().as_deref(),
        Some(idp.issuer())
    );
    assert!(discovery_cfg.configured());
    let _ = start_oidc(&discovery_app).await;

    // Default redirect URI: Elixir's `OidcRedirectUri.default/1`, always
    // https on the configured host (never the public origin's scheme/port).
    let default_redirect = oidc_app(
        mydia_db::Backend::Sqlite,
        idp.clone(),
        &[("OIDC_REDIRECT_URI", ""), ("URL_HOST", "media.example")],
    )
    .await;
    let cfg = OidcConfig::from_config(&default_redirect.state.config.current());
    assert_eq!(cfg.redirect_uri, None);
    let started = start_oidc(&default_redirect).await;
    assert_eq!(
        started.params["redirect_uri"],
        "https://media.example/auth/oidc/callback"
    );

    // Defaults match Elixir.
    let app = oidc_app(mydia_db::Backend::Sqlite, idp, &[]).await;
    let cfg = OidcConfig::from_config(&app.state.config.current());
    assert_eq!(cfg.scopes, "openid profile email");
    assert!(!cfg.link_by_email);
    assert_eq!(cfg.default_role, Role::Guest);
}

#[tokio::test]
async fn bootstrap_and_provider_routes_respect_oidc_enabled() {
    let idp = FakeIdp::new("https://idp.example.test");
    let app = oidc_app(mydia_db::Backend::Sqlite, idp.clone(), &[]).await;
    let bootstrap = app.get("/api/v1/accounts/bootstrap", None).await;
    assert_eq!(bootstrap.body["oidc_enabled"], true);

    let started = start_oidc(&app).await;
    let url = url::Url::parse(&started.location).unwrap();
    assert_eq!(
        url.origin().ascii_serialization(),
        "https://idp.example.test"
    );
    assert_eq!(url.path(), "/authorize");
    assert_eq!(started.params["response_type"], "code");
    assert_eq!(started.params["client_id"], "mydia-client");
    assert_eq!(
        started.params["redirect_uri"],
        "http://localhost:4000/auth/oidc/callback"
    );
    assert_eq!(started.params["scope"], "openid profile email");
    assert_eq!(started.params["response_mode"], "query");
    assert_eq!(started.params["code_challenge_method"], "S256");
    assert!(!started.params["state"].is_empty());
    assert_eq!(started.params["nonce"].len(), 43);
    assert_eq!(started.params["code_challenge"].len(), 43);

    // Discovery is cached across requests.
    let _ = start_oidc(&app).await;
    assert_eq!(idp.discovery_calls(), 1);

    // Elixir's runtime configures Ueberauth from the issuer/client
    // credentials, not `OIDC_ENABLED`: the flag being false does not disable a
    // configured provider.
    let without_flag = oidc_app(
        mydia_db::Backend::Sqlite,
        idp.clone(),
        &[("OIDC_ENABLED", "false")],
    )
    .await;
    let bootstrap = without_flag.get("/api/v1/accounts/bootstrap", None).await;
    assert_eq!(bootstrap.body["oidc_enabled"], true);
    let started = start_oidc(&without_flag).await;
    assert_eq!(started.params["client_id"], "mydia-client");

    // Missing credentials is unconfigured (with the flag off, which is a
    // valid config because local sign-in is still on).
    let unconfigured = App::with_env(
        mydia_db::Backend::Sqlite,
        &[("OIDC_ENABLED", "false")],
        |_| {},
    )
    .await;
    let bootstrap = unconfigured.get("/api/v1/accounts/bootstrap", None).await;
    assert_eq!(bootstrap.body["oidc_enabled"], false);
    let res = unconfigured.get("/auth/oidc", None).await;
    assert_eq!(res.location(), "/auth/login?error=oidc_not_configured");
    let res = unconfigured.get("/auth/other", None).await;
    assert_eq!(res.location(), "/auth/login?error=oidc_not_configured");
}

#[tokio::test]
async fn discovery_failure_redirects_with_error() {
    let idp = FakeIdp::new("https://idp.example.test");
    idp.set_discovery_failure();
    let app = oidc_app(mydia_db::Backend::Sqlite, idp, &[]).await;
    let res = app.get("/auth/oidc", None).await;
    assert_eq!(res.status, StatusCode::FOUND);
    assert_eq!(res.location(), "/auth/login?error=oidc_unavailable");
}

#[tokio::test]
async fn callback_signs_in_creates_and_promotes_the_first_user() {
    for backend in backends_or_sqlite() {
        let idp = FakeIdp::new("https://idp.example.test");
        let app = oidc_app(backend, idp.clone(), &[]).await;
        let started = start_oidc(&app).await;
        let now = app.clock.now().timestamp();
        idp.prepare(
            &started.params["nonce"],
            now,
            json!({
                "sub": "sub-new",
                "email": "fresh@example.test",
                "name": "Fresh Person",
                "preferred_username": "fresh",
            }),
        );
        let res = callback(&app, &started, None, "code-1").await;
        assert_eq!(res.status, StatusCode::FOUND, "{}", res.body);
        assert_eq!(res.location(), "/");
        let session = res.cookie("mydia_session").unwrap();
        assert!(
            res.set_cookie("mydia_oidc_state")
                .unwrap()
                .contains("Max-Age=0")
        );

        let accounts = app.accounts();
        let user = accounts
            .get_user_by_oidc("sub-new", "oidc")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(user.username.as_deref(), Some("fresh"));
        assert_eq!(user.email.as_deref(), Some("fresh@example.test"));
        assert_eq!(user.display_name.as_deref(), Some("Fresh Person"));
        assert_eq!(user.role, Role::Admin);
        let me = app.get("/api/v1/accounts/me", Some(&session)).await;
        assert_eq!(me.status, StatusCode::OK, "{}", me.body);
        assert_eq!(me.body["id"], user.id.to_string());
        assert!(me.body["last_login_at"].is_string());

        // The token exchange used PKCE and posted the client secret.
        let forms = idp.token_forms();
        let form = &forms[0];
        assert_eq!(form["grant_type"], "authorization_code");
        assert_eq!(form["code"], "code-1");
        assert_eq!(form["client_id"], "mydia-client");
        assert_eq!(form["client_secret"], "secret");
        assert_eq!(
            form["redirect_uri"],
            "http://localhost:4000/auth/oidc/callback"
        );
        assert_eq!(
            b64(&Sha256::digest(form["code_verifier"].as_bytes())),
            started.params["code_challenge"]
        );
        // Both methods advertised: Elixir prefers client_secret_post.
        assert_eq!(idp.token_authorizations(), vec![None]);
        assert_eq!(idp.userinfo_token().as_deref(), Some("access-1"));
        assert_eq!(idp.jwks_calls(), 1);
        assert_eq!(idp.token_calls(), 1);
        assert_eq!(idp.userinfo_calls(), 1);
    }
}

#[tokio::test]
async fn a_sign_in_on_another_address_of_the_server_returns_there() {
    let idp = FakeIdp::new("https://idp.example.test");
    // `OIDC_REDIRECT_URI` is set and names the public address.
    let mut app = oidc_app(mydia_db::Backend::Sqlite, idp.clone(), &[]).await;
    let origin = ListenerOrigin("https://mydia.tail1.ts.net".to_owned());
    app.router = app.router.clone().layer(axum::Extension(origin));
    let there = "https://mydia.tail1.ts.net/auth/oidc/callback";

    let started = start_oidc(&app).await;
    assert_eq!(started.params["redirect_uri"], there);
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-tailnet", "email": "tailnet@example.test"}),
    );
    let res = callback(&app, &started, None, "code-1").await;
    assert_eq!(res.location(), "/", "{}", res.body);
    assert!(res.cookie("mydia_session").is_some());
    assert_eq!(idp.token_forms()[0]["redirect_uri"], there);
}

#[tokio::test]
async fn token_exchange_server_client_secret_basic_per_provider_metadata() {
    use base64::Engine as _;
    let expected = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("mydia-client:secret")
    );
    for (methods, expect_basic) in [
        (json!(["client_secret_basic"]), true),
        (Value::Null, true),
        (json!(["client_secret_basic", "client_secret_post"]), false),
    ] {
        let idp = FakeIdp::new("https://idp.example.test");
        idp.set_auth_methods(methods);
        let app = oidc_app(mydia_db::Backend::Sqlite, idp.clone(), &[]).await;
        let started = start_oidc(&app).await;
        idp.prepare(
            &started.params["nonce"],
            app.clock.now().timestamp(),
            json!({"sub": "sub-basic", "email": "basic@example.test"}),
        );
        let res = callback(&app, &started, None, "code-1").await;
        assert_eq!(res.location(), "/", "{}", res.body);
        let forms = idp.token_forms();
        let form = &forms[0];
        if expect_basic {
            assert!(!form.contains_key("client_id"));
            assert!(!form.contains_key("client_secret"));
            assert_eq!(idp.token_authorizations(), vec![Some(expected.clone())]);
        } else {
            assert_eq!(form["client_id"], "mydia-client");
            assert_eq!(form["client_secret"], "secret");
            assert_eq!(idp.token_authorizations(), vec![None]);
        }
    }

    // A provider that offers only unsupported methods fails the exchange
    // without posting a token request.
    let idp = FakeIdp::new("https://idp.example.test");
    idp.set_auth_methods(json!(["private_key_jwt"]));
    let app = oidc_app(mydia_db::Backend::Sqlite, idp.clone(), &[]).await;
    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-basic", "email": "basic@example.test"}),
    );
    let res = callback(&app, &started, None, "code-1").await;
    assert_eq!(res.location(), "/auth/login?error=oidc_token_failed");
    assert_eq!(idp.token_forms().len(), 0);
}

#[tokio::test]
async fn callback_token_error_description_rides_in_a_signed_flash() {
    let idp = FakeIdp::new("https://idp.example.test");
    let app = oidc_app(mydia_db::Backend::Sqlite, idp.clone(), &[]).await;
    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-token-error"}),
    );
    idp.set_token_status(400);
    idp.set_token_error(json!({
        "error": "invalid_grant",
        "error_description": "The authorization code has expired",
    }));

    let res = callback(&app, &started, None, "code").await;
    assert_eq!(res.status, StatusCode::FOUND, "{}", res.body);
    // The redirect carries only the code, never the provider's description.
    assert_eq!(res.location(), "/auth/login?error=oidc_token_failed");
    assert!(!res.location().contains("authorization code"));
    assert!(!res.location().contains("invalid_grant"));

    // The description travels in the signed `mydia_flash` cookie, unreadable
    // without the signature key.
    let flash_header = res.set_cookie("mydia_flash").unwrap();
    assert!(flash_header.contains("HttpOnly"));
    assert!(flash_header.contains("Max-Age=300"));
    let flash_cookie = res.cookie("mydia_flash").unwrap();
    assert!(!flash_cookie.contains("authorization code"));
    assert!(!flash_cookie.contains("invalid_grant"));

    // The flash endpoint verifies it, answers `AuthController.format_errors/1`'s
    // text (`message (message_key)`) and clears the cookie.
    let flash = app.get("/api/v1/accounts/flash", Some(&flash_cookie)).await;
    assert_eq!(flash.status, StatusCode::OK, "{}", flash.body);
    assert_eq!(
        flash.body["errors"],
        "The authorization code has expired (invalid_grant)"
    );
    assert!(
        flash
            .set_cookie("mydia_flash")
            .unwrap()
            .contains("Max-Age=0")
    );

    // A forged cookie is not trusted and is cleared.
    let forged = app
        .get("/api/v1/accounts/flash", Some("mydia_flash=not-a-token"))
        .await;
    assert_eq!(forged.status, StatusCode::OK);
    assert!(forged.body.get("errors").is_none());
    assert!(
        forged
            .set_cookie("mydia_flash")
            .unwrap()
            .contains("Max-Age=0")
    );
}

#[tokio::test]
async fn callback_claim_and_signature_failures_carry_ueberauths_text() {
    use jsonwebtoken::Algorithm;
    let idp = FakeIdp::new("https://idp.example.test");
    let app = oidc_app(mydia_db::Backend::Sqlite, idp.clone(), &[]).await;
    let now = app.clock.now().timestamp();

    // Nonce mismatch: `{:missing_claim, {nonce, expected}, claims}`.
    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        now,
        json!({"sub": "sub-nonce", "nonce": "wrong"}),
    );
    let res = callback(&app, &started, None, "code").await;
    assert_eq!(res.location(), "/auth/login?error=oidc_invalid_token");
    let flash_cookie = res.cookie("mydia_flash").unwrap();
    let flash = app.get("/api/v1/accounts/flash", Some(&flash_cookie)).await;
    assert_eq!(
        flash.body["errors"],
        format!(
            "Received invalid claim nonce: expected {:?}, got \"wrong\" (nonce)",
            started.params["nonce"]
        )
    );

    // Issuer mismatch.
    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        now,
        json!({"sub": "sub-iss", "iss": "https://evil.example.test"}),
    );
    let res = callback(&app, &started, None, "code").await;
    assert_eq!(res.location(), "/auth/login?error=oidc_invalid_token");
    let flash_cookie = res.cookie("mydia_flash").unwrap();
    let flash = app.get("/api/v1/accounts/flash", Some(&flash_cookie)).await;
    assert_eq!(
        flash.body["errors"],
        "Received invalid claim iss: expected \"https://idp.example.test\", got \"https://evil.example.test\" (iss)"
    );

    // Signature failure: `no_matching_key` with the callback message key.
    idp.set_id_token_algs(json!(["HS256"]));
    let app = oidc_app(mydia_db::Backend::Sqlite, idp.clone(), &[]).await;
    let started = start_oidc(&app).await;
    idp.prepare(&started.params["nonce"], now, json!({"sub": "sub-sig"}));
    idp.set_hmac_with_secret(Algorithm::HS256, "not-the-client-secret");
    let res = callback(&app, &started, None, "code").await;
    assert_eq!(res.location(), "/auth/login?error=oidc_invalid_token");
    let flash_cookie = res.cookie("mydia_flash").unwrap();
    let flash = app.get("/api/v1/accounts/flash", Some(&flash_cookie)).await;
    assert_eq!(flash.body["errors"], "Invalid signature (handle_callback!)");
}

#[tokio::test]
async fn callback_role_claims_default_and_existing_role_preserved() {
    let idp = FakeIdp::new("https://idp.example.test");
    let app = oidc_app(
        mydia_db::Backend::Sqlite,
        idp.clone(),
        &[("OIDC_DEFAULT_ROLE", "readonly")],
    )
    .await;
    app.create_user("admin", Role::Admin, "password1").await;
    let accounts = app.accounts();

    // No claim: uses oidc_default_role.
    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-default", "email": "default@example.test"}),
    );
    let res = callback(&app, &started, None, "code").await;
    assert_eq!(res.location(), "/");
    let user = accounts
        .get_user_by_oidc("sub-default", "oidc")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(user.role, Role::Readonly);

    // A groups claim in userinfo wins.
    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-group", "email": "group@example.test"}),
    );
    idp.set_userinfo(json!({"groups": ["users"]}));
    let res = callback(&app, &started, None, "code").await;
    assert_eq!(res.location(), "/");
    let grouped = accounts
        .get_user_by_oidc("sub-group", "oidc")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(grouped.role, Role::User);

    // Existing accounts keep their role when the default changes.
    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-default", "email": "default@example.test"}),
    );
    idp.set_userinfo(json!({}));
    let res = callback(&app, &started, None, "code").await;
    assert_eq!(res.location(), "/");
    let again = accounts
        .get_user_by_oidc("sub-default", "oidc")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again.id, user.id);
    assert_eq!(again.role, Role::Readonly);

    // display_name falls back to email, and picture becomes avatar_url.
    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({
            "sub": "sub-pic",
            "email": "pic@example.test",
            "picture": "https://img.example.test/a.png",
        }),
    );
    let res = callback(&app, &started, None, "code").await;
    assert_eq!(res.location(), "/");
    let pic = accounts
        .get_user_by_oidc("sub-pic", "oidc")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pic.display_name.as_deref(), Some("pic@example.test"));
    assert_eq!(
        pic.avatar_url.as_deref(),
        Some("https://img.example.test/a.png")
    );
}

#[tokio::test]
async fn callback_links_by_verified_email_only() {
    let idp = FakeIdp::new("https://idp.example.test");
    let app = oidc_app(
        mydia_db::Backend::Sqlite,
        idp.clone(),
        &[("OIDC_LINK_BY_EMAIL", "true")],
    )
    .await;
    let accounts = app.accounts();
    let local = accounts
        .create_user(NewUser {
            username: "rowan".to_owned(),
            email: Some("Rowan@example.test".to_owned()),
            display_name: None,
            role: Role::Readonly,
            password: Some("password1".to_owned()),
        })
        .await
        .unwrap();

    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({
            "sub": "sub-auto",
            "email": "rowan@example.test",
            "email_verified": true,
            "email_verified_extra": true,
        }),
    );
    let res = callback(&app, &started, None, "code").await;
    assert_eq!(res.location(), "/");
    let linked = accounts
        .get_user_by_oidc("sub-auto", "oidc")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(linked.id, local.id);
    assert_eq!(linked.role, Role::Readonly);

    // The string "true" is not a verified email.
    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({
            "sub": "sub-string",
            "email": "second@example.test",
            "email_verified": "true",
        }),
    );
    let res = callback(&app, &started, None, "code").await;
    assert_eq!(res.location(), "/");
    let created = accounts
        .get_user_by_oidc("sub-string", "oidc")
        .await
        .unwrap()
        .unwrap();
    assert_ne!(created.id, local.id);
}

#[tokio::test]
async fn first_sso_sign_in_starts_onboarding() {
    for backend in backends_or_sqlite() {
        let idp = FakeIdp::new("https://idp.example.test");
        let app = oidc_app(backend, idp.clone(), &[]).await;
        let accounts = app.accounts();
        let sign_in = async |claims: Value| {
            let started = start_oidc(&app).await;
            idp.prepare(
                &started.params["nonce"],
                app.clock.now().timestamp(),
                claims,
            );
            callback(&app, &started, None, "code")
                .await
                .location()
                .to_owned()
        };

        let claims = json!({"sub": "sub-new", "email": "fresh@example.test"});
        assert_eq!(sign_in(claims.clone()).await, "/");
        let user = accounts
            .get_user_by_oidc("sub-new", "oidc")
            .await
            .unwrap()
            .unwrap();
        let prefs = accounts.preferences(user.id).await.unwrap();
        assert_eq!(prefs["onboarding"], "pending");

        // Later sign-ins leave the answer alone.
        accounts
            .update_preferences(
                user.id,
                Map::from_iter([("onboarding".to_owned(), json!("done"))]),
            )
            .await
            .unwrap();
        assert_eq!(sign_in(claims).await, "/");
        let prefs = accounts.preferences(user.id).await.unwrap();
        assert_eq!(prefs["onboarding"], "done");

        // A refused account leaves no rows behind.
        let taken = json!({"sub": "sub-other", "email": "fresh@example.test"});
        assert_eq!(sign_in(taken).await, "/auth/login?error=oidc_email_taken");
        assert_eq!(accounts.user_count().await.unwrap(), 1);
        let rows = user_preferences::Entity::find()
            .count(app.state.db.conn())
            .await
            .unwrap();
        assert_eq!(rows, 1);
    }
}

#[tokio::test]
async fn callback_email_collision_and_failures_redirect() {
    let idp = FakeIdp::new("https://idp.example.test");
    let app = oidc_app(mydia_db::Backend::Sqlite, idp.clone(), &[]).await;
    let accounts = app.accounts();
    let pat = accounts
        .create_user(NewUser {
            username: "pat".to_owned(),
            email: Some("pat@example.test".to_owned()),
            display_name: None,
            role: Role::User,
            password: Some("password1".to_owned()),
        })
        .await
        .unwrap();

    // Email collision without link_by_email.
    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-1", "email": "pat@example.test", "email_verified": true}),
    );
    let res = callback(&app, &started, None, "code").await;
    assert_eq!(res.location(), "/auth/login?error=oidc_email_taken");
    assert!(
        accounts
            .get_user_by_oidc("sub-1", "oidc")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        accounts.get_user(pat.id).await.unwrap().unwrap().auth_type,
        mydia_accounts::AuthType::Local
    );

    // Wrong state value.
    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-2", "email": "two@example.test"}),
    );
    let res = app
        .get(
            "/auth/oidc/callback?code=code&state=wrong",
            Some(&started.cookie),
        )
        .await;
    assert_eq!(res.location(), "/auth/login?error=oidc_invalid_state");

    // Missing state cookie.
    let started = start_oidc(&app).await;
    let res = app
        .get(
            &format!(
                "/auth/oidc/callback?code=code&state={}",
                started.params["state"]
            ),
            None,
        )
        .await;
    assert_eq!(res.location(), "/auth/login?error=oidc_invalid_state");

    // Provider error parameter.
    let res = app
        .get(
            "/auth/oidc/callback?error=access_denied&error_description=no",
            None,
        )
        .await;
    assert_eq!(res.location(), "/auth/login?error=oidc_missing_code");

    // Token exchange non-2xx.
    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-3", "email": "three@example.test"}),
    );
    idp.set_token_status(400);
    let res = callback(&app, &started, None, "code").await;
    assert_eq!(res.location(), "/auth/login?error=oidc_token_failed");

    // Userinfo failure.
    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-4", "email": "four@example.test"}),
    );
    idp.set_userinfo_failure();
    let res = callback(&app, &started, None, "code").await;
    assert_eq!(res.location(), "/auth/login?error=oidc_userinfo_failed");

    // Token failures: wrong nonce, wrong issuer, wrong audience, expired, alg none.
    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-5", "nonce": "wrong"}),
    );
    assert_eq!(
        callback(&app, &started, None, "code").await.location(),
        "/auth/login?error=oidc_invalid_token"
    );

    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-6", "iss": "https://evil.example.test"}),
    );
    assert_eq!(
        callback(&app, &started, None, "code").await.location(),
        "/auth/login?error=oidc_invalid_token"
    );

    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-7", "aud": "another-client"}),
    );
    assert_eq!(
        callback(&app, &started, None, "code").await.location(),
        "/auth/login?error=oidc_invalid_token"
    );

    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-8", "exp": app.clock.now().timestamp() - 1}),
    );
    assert_eq!(
        callback(&app, &started, None, "code").await.location(),
        "/auth/login?error=oidc_invalid_token"
    );

    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-9"}),
    );
    idp.set_alg_none();
    assert_eq!(
        callback(&app, &started, None, "code").await.location(),
        "/auth/login?error=oidc_invalid_token"
    );

    // JWKS failure on a fresh app (the successful callbacks above cached the
    // key set).
    let idp2 = FakeIdp::new("https://idp.example.test");
    idp2.set_jwks_failure();
    let app2 = oidc_app(mydia_db::Backend::Sqlite, idp2.clone(), &[]).await;
    let started = start_oidc(&app2).await;
    idp2.prepare(
        &started.params["nonce"],
        app2.clock.now().timestamp(),
        json!({"sub": "sub-10"}),
    );
    assert_eq!(
        callback(&app2, &started, None, "code").await.location(),
        "/auth/login?error=oidc_unavailable"
    );

    // POST form_post callback works like GET.
    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-post", "email": "post@example.test"}),
    );
    let form = format!("code=code&state={}", started.params["state"]);
    let res = app
        .send(
            Request::post("/auth/oidc/callback")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(header::COOKIE, &started.cookie)
                .body(Body::from(form))
                .unwrap(),
        )
        .await;
    assert_eq!(res.location(), "/");
    assert!(
        accounts
            .get_user_by_oidc("sub-post", "oidc")
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn hmac_id_tokens_verify_with_the_client_secret_when_the_provider_lists_them() {
    use jsonwebtoken::Algorithm;
    for alg in [Algorithm::HS256, Algorithm::HS384, Algorithm::HS512] {
        let name = format!("{alg:?}");
        let idp = FakeIdp::new("https://idp.example.test");
        let app = oidc_app(mydia_db::Backend::Sqlite, idp.clone(), &[]).await;
        let now = app.clock.now().timestamp();

        // The provider does not list HMAC: refused, as oidcc's allowed list.
        idp.set_id_token_algs(json!(["ES256"]));
        let started = start_oidc(&app).await;
        idp.prepare(&started.params["nonce"], now, json!({"sub": "hs-1"}));
        idp.set_hmac(alg);
        assert_eq!(
            callback(&app, &started, None, "code").await.location(),
            "/auth/login?error=oidc_invalid_token",
            "{name} unlisted"
        );

        // Listed: the client secret is the key.
        idp.set_id_token_algs(json!(["ES256", name]));
        // Provider metadata is cached for 300 s: use a fresh app.
        let app = oidc_app(mydia_db::Backend::Sqlite, idp.clone(), &[]).await;
        let started = start_oidc(&app).await;
        idp.prepare(
            &started.params["nonce"],
            now,
            json!({"sub": "hs-2", "email": "hs@example.test"}),
        );
        idp.set_hmac(alg);
        let res = callback(&app, &started, None, "code").await;
        assert_eq!(res.location(), "/", "{name} listed");
        assert!(res.cookie("mydia_session").is_some());
        assert!(
            app.accounts()
                .get_user_by_oidc("hs-2", "oidc")
                .await
                .unwrap()
                .is_some()
        );

        // A token signed with another secret is refused.
        let started = start_oidc(&app).await;
        idp.prepare(&started.params["nonce"], now, json!({"sub": "hs-3"}));
        idp.set_hmac_with_secret(alg, "not-the-client-secret");
        assert_eq!(
            callback(&app, &started, None, "code").await.location(),
            "/auth/login?error=oidc_invalid_token",
            "{name} wrong secret"
        );
    }
}

#[tokio::test]
async fn unsigned_id_tokens_need_a_listed_none_alg_and_a_matching_userinfo_subject() {
    let idp = FakeIdp::new("https://idp.example.test");
    idp.set_id_token_algs(json!(["ES256", "none"]));
    let app = oidc_app(mydia_db::Backend::Sqlite, idp.clone(), &[]).await;
    let now = app.clock.now().timestamp();

    // Userinfo vouches for the subject: accepted.
    let started = start_oidc(&app).await;
    idp.prepare(&started.params["nonce"], now, json!({"sub": "none-1"}));
    idp.set_alg_none();
    idp.set_userinfo(json!({"sub": "none-1", "email": "none@example.test"}));
    let res = callback(&app, &started, None, "code").await;
    assert_eq!(res.location(), "/", "{}", res.body);
    assert!(
        app.accounts()
            .get_user_by_oidc("none-1", "oidc")
            .await
            .unwrap()
            .is_some()
    );

    // Userinfo names someone else: `bad_subject`.
    let started = start_oidc(&app).await;
    idp.prepare(&started.params["nonce"], now, json!({"sub": "none-2"}));
    idp.set_alg_none();
    idp.set_userinfo(json!({"sub": "someone-else"}));
    assert_eq!(
        callback(&app, &started, None, "code").await.location(),
        "/auth/login?error=oidc_invalid_subject"
    );

    // No userinfo subject at all: nothing vouches for the unsigned token.
    let started = start_oidc(&app).await;
    idp.prepare(&started.params["nonce"], now, json!({"sub": "none-3"}));
    idp.set_alg_none();
    assert_eq!(
        callback(&app, &started, None, "code").await.location(),
        "/auth/login?error=oidc_invalid_subject"
    );
}

#[tokio::test]
async fn userinfo_subject_must_match_the_signed_id_token() {
    let idp = FakeIdp::new("https://idp.example.test");
    let app = oidc_app(mydia_db::Backend::Sqlite, idp.clone(), &[]).await;
    let started = start_oidc(&app).await;
    idp.prepare(
        &started.params["nonce"],
        app.clock.now().timestamp(),
        json!({"sub": "sub-real"}),
    );
    idp.set_userinfo(json!({"sub": "sub-forged"}));
    assert_eq!(
        callback(&app, &started, None, "code").await.location(),
        "/auth/login?error=oidc_invalid_subject"
    );
    assert!(
        app.accounts()
            .get_user_by_oidc("sub-forged", "oidc")
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn callback_without_a_code_reports_the_missing_code() {
    let idp = FakeIdp::new("https://idp.example.test");
    let app = oidc_app(mydia_db::Backend::Sqlite, idp.clone(), &[]).await;
    let started = start_oidc(&app).await;
    let res = app
        .get(
            &format!("/auth/oidc/callback?state={}", started.params["state"]),
            Some(&started.cookie),
        )
        .await;
    assert_eq!(res.location(), "/auth/login?error=oidc_missing_code");
    let started = start_oidc(&app).await;
    let res = app
        .get(
            &format!(
                "/auth/oidc/callback?error=access_denied&state={}",
                started.params["state"]
            ),
            Some(&started.cookie),
        )
        .await;
    assert_eq!(res.location(), "/auth/login?error=oidc_missing_code");
}

#[tokio::test]
async fn link_and_unlink_browser_routes() {
    for backend in backends_or_sqlite() {
        let idp = FakeIdp::new("https://idp.example.test");
        let app = oidc_app(backend, idp.clone(), &[]).await;
        let accounts = app.accounts();
        let admin = app.create_user("admin", Role::Admin, "password1").await;
        let target = app.create_user("alice", Role::User, "password1").await;
        let session = app.session_for("alice", "password1").await;

        // Requires authentication.
        let res = browser_post(&app, "POST", "/auth/oidc/link", "other=1").await;
        assert_eq!(res.location(), "/auth/login");
        // Cross-site post is refused.
        let res = app
            .send(
                Request::post("/auth/oidc/link")
                    .header("origin", "https://evil.example")
                    .header(header::COOKIE, &session)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(res.location(), "/auth/login?error=invalid_request");

        let res = browser_post(&app, "POST", "/auth/oidc/link", &session).await;
        assert_eq!(res.status, StatusCode::FOUND, "{}", res.body);
        assert_eq!(res.location(), "/auth/oidc");
        let link_cookie = res.cookie("mydia_oidc_link").unwrap();
        assert!(
            res.set_cookie("mydia_oidc_link")
                .unwrap()
                .contains("Max-Age=600")
        );

        // Complete the flow with that link intent.
        let started = start_oidc(&app).await;
        let now = app.clock.now().timestamp();
        idp.prepare(
            &started.params["nonce"],
            now,
            json!({"sub": "sub-link", "email": "link@example.test"}),
        );
        let cookies = format!("{session}; {link_cookie}; {}", started.cookie);
        let res = app
            .get(
                &format!(
                    "/auth/oidc/callback?code=code&state={}",
                    started.params["state"]
                ),
                Some(&cookies),
            )
            .await;
        assert_eq!(res.status, StatusCode::FOUND, "{}", res.body);
        assert_eq!(res.location(), "/profile");
        let user = app.user_row(target).await;
        assert_eq!(user.oidc_sub.as_deref(), Some("sub-link"));
        assert_eq!(user.oidc_issuer.as_deref(), Some("oidc"));
        assert!(
            res.set_cookie("mydia_oidc_link")
                .unwrap()
                .contains("Max-Age=0")
        );
        assert!(
            res.set_cookie("mydia_oidc_state")
                .unwrap()
                .contains("Max-Age=0")
        );

        // Already linked is refused without setting intent.
        let res = browser_post(&app, "POST", "/auth/oidc/link", &session).await;
        assert_eq!(res.location(), "/profile?error=oidc_already_linked");

        // Unlink refuses an SSO-only account.
        let sso_only = accounts
            .upsert_user_from_oidc(
                "sub-sso",
                "oidc",
                user_attrs("user", Some("sso@example.test"), false, false),
            )
            .await
            .unwrap();
        let sso_session = signed_session(&app, sso_only.id);
        let res = browser_post(&app, "DELETE", "/auth/oidc/link", &sso_session).await;
        assert_eq!(res.location(), "/profile?error=oidc_no_local_credential");
        assert!(app.user_row(sso_only.id).await.oidc_sub.is_some());

        // Unlink works for an account with a local password.
        // 303, so that the page's `fetch` follows it with GET.
        let res = browser_post(&app, "DELETE", "/auth/oidc/link", &session).await;
        assert_eq!(res.status, StatusCode::SEE_OTHER);
        assert_eq!(res.location(), "/profile");
        assert!(app.user_row(target).await.oidc_sub.is_none());

        // Expired link intent returns to the profile with link_expired.
        let res = browser_post(&app, "POST", "/auth/oidc/link", &session).await;
        let link_cookie = res.cookie("mydia_oidc_link").unwrap();
        app.clock.advance(chrono::TimeDelta::seconds(601));
        let started = start_oidc(&app).await;
        idp.prepare(
            &started.params["nonce"],
            app.clock.now().timestamp(),
            json!({"sub": "sub-expired", "email": "expired@example.test"}),
        );
        let cookies = format!("{session}; {link_cookie}; {}", started.cookie);
        let res = app
            .get(
                &format!(
                    "/auth/oidc/callback?code=code&state={}",
                    started.params["state"]
                ),
                Some(&cookies),
            )
            .await;
        assert_eq!(res.location(), "/profile?error=oidc_link_expired");
        assert!(app.user_row(target).await.oidc_sub.is_none());

        // Intent for a different signed-in user is refused.
        let res = browser_post(&app, "POST", "/auth/oidc/link", &session).await;
        let link_cookie = res.cookie("mydia_oidc_link").unwrap();
        let admin_session = app.session_for("admin", "password1").await;
        let started = start_oidc(&app).await;
        idp.prepare(
            &started.params["nonce"],
            app.clock.now().timestamp(),
            json!({"sub": "sub-mismatch", "email": "mismatch@example.test"}),
        );
        let cookies = format!("{admin_session}; {link_cookie}; {}", started.cookie);
        let res = app
            .get(
                &format!(
                    "/auth/oidc/callback?code=code&state={}",
                    started.params["state"]
                ),
                Some(&cookies),
            )
            .await;
        assert_eq!(res.location(), "/profile?error=oidc_link_expired");
        assert!(app.user_row(target).await.oidc_sub.is_none());
        assert!(app.user_row(admin).await.oidc_sub.is_none());

        // Provider failure drops intent and returns to the profile.
        let res = browser_post(&app, "POST", "/auth/oidc/link", &session).await;
        let link_cookie = res.cookie("mydia_oidc_link").unwrap();
        let res = app
            .send(
                Request::get("/auth/oidc/callback?error=access_denied")
                    .header(header::COOKIE, format!("{session}; {link_cookie}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(res.location(), "/profile?error=oidc_missing_code");
        assert!(
            res.set_cookie("mydia_oidc_link")
                .unwrap()
                .contains("Max-Age=0")
        );
        assert!(app.user_row(target).await.oidc_sub.is_none());
    }
}

#[tokio::test]
async fn unlink_refused_while_local_auth_disabled() {
    let idp = FakeIdp::new("https://idp.example.test");
    let app = oidc_app(
        mydia_db::Backend::Sqlite,
        idp.clone(),
        &[("LOCAL_AUTH_ENABLED", "false")],
    )
    .await;
    let accounts = app.accounts();
    let user = accounts
        .create_user(NewUser {
            username: "alice".to_owned(),
            email: Some("alice@example.test".to_owned()),
            display_name: None,
            role: Role::User,
            password: Some("password1".to_owned()),
        })
        .await
        .unwrap();
    accounts
        .link_oidc_identity(user.id, "sub-1", "oidc")
        .await
        .unwrap();
    let session = signed_session(&app, user.id);
    let res = browser_post(&app, "DELETE", "/auth/oidc/link", &session).await;
    assert_eq!(res.location(), "/profile?error=oidc_local_auth_disabled");
    assert!(app.user_row(user.id).await.oidc_sub.is_some());
}

#[tokio::test]
async fn upsert_link_and_unlink_service_rules_on_every_backend() {
    for backend in backends_or_sqlite() {
        let test_db = TestDb::migrated(backend).await;
        let clock = StdArc::new(FixedClock::new(common::default_now()));
        let accounts = Accounts::new(test_db.db().clone(), clock.clone(), EventBus::new(16));

        // First OIDC account auto-promotes to admin.
        let first = accounts
            .upsert_user_from_oidc(
                "sub-first",
                "oidc",
                user_attrs("guest", Some("first@example.test"), false, false),
            )
            .await
            .unwrap();
        assert_eq!(first.role, Role::Admin);
        assert_eq!(first.username.as_deref(), Some("first"));
        assert_eq!(first.auth_type, mydia_accounts::AuthType::Oidc);

        // Later accounts get the claim/default role, not admin.
        let guest = accounts
            .upsert_user_from_oidc(
                "sub-guest",
                "oidc",
                user_attrs("guest", Some("guest@example.test"), false, false),
            )
            .await
            .unwrap();
        assert_eq!(guest.role, Role::Guest);

        // A username tier upgrade upgrades email-derived names, never downgrades,
        // and never overwrites a locally chosen name.
        let mut attrs = user_attrs("user", Some("robin.vega@example.test"), false, false);
        attrs.preferred_username = Some("tonix".to_owned());
        let robin = accounts
            .upsert_user_from_oidc("sub-robin", "oidc", attrs.clone())
            .await
            .unwrap();
        assert_eq!(robin.username.as_deref(), Some("tonix"));
        assert_eq!(
            test_db_row(&test_db, robin.id)
                .await
                .username_source
                .as_deref(),
            Some("idp")
        );
        let mut downgrade = attrs.clone();
        downgrade.preferred_username = None;
        let again = accounts
            .upsert_user_from_oidc("sub-robin", "oidc", downgrade)
            .await
            .unwrap();
        assert_eq!(again.username.as_deref(), Some("tonix"));

        // Colliding claims suffix, including case-insensitively.
        let local = accounts
            .create_user(NewUser {
                username: "Tonix".to_owned(),
                email: Some("local@example.test".to_owned()),
                display_name: None,
                role: Role::User,
                password: Some("password1".to_owned()),
            })
            .await
            .unwrap();
        let collided = accounts
            .upsert_user_from_oidc(
                "sub-collide",
                "oidc",
                OidcUserAttrs {
                    email: Some("collide@example.test".to_owned()),
                    preferred_username: Some("tonix".to_owned()),
                    ..attrs.clone()
                },
            )
            .await
            .unwrap();
        assert_eq!(collided.username.as_deref(), Some("tonix-2"));
        assert_ne!(collided.id, local.id);

        // Sub fallback names an account with neither email nor claim.
        let sub_only = accounts
            .upsert_user_from_oidc(
                "abcdef1234567890",
                "oidc",
                user_attrs("user", None, false, false),
            )
            .await
            .unwrap();
        assert_eq!(sub_only.username.as_deref(), Some("oidc-abcdef12"));
        assert_eq!(
            test_db_row(&test_db, sub_only.id)
                .await
                .username_source
                .as_deref(),
            Some("sub")
        );

        // Email auto-link only when enabled, verified and unambiguous.
        let target = accounts
            .create_user(NewUser {
                username: "pat".to_owned(),
                email: Some("Pat@example.test".to_owned()),
                display_name: None,
                role: Role::Readonly,
                password: Some("password1".to_owned()),
            })
            .await
            .unwrap();
        let error = accounts
            .upsert_user_from_oidc(
                "sub-pat-off",
                "oidc",
                user_attrs("admin", Some("Pat@example.test"), true, false),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, OidcError::EmailTaken), "{error:?}");
        let linked = accounts
            .upsert_user_from_oidc(
                "sub-pat-on",
                "oidc",
                user_attrs("admin", Some("pat@example.test"), true, true),
            )
            .await
            .unwrap();
        assert_eq!(linked.id, target.id);
        assert_eq!(linked.role, Role::Readonly);
        assert_eq!(linked.email.as_deref(), Some("pat@example.test"));

        // Existing user whose IdP email belongs to another account keeps its email
        // and refreshes the other claims.
        let mut refresh = user_attrs("guest", Some("guest@example.test"), false, false);
        refresh.display_name = Some("Renamed Person".to_owned());
        let refreshed = accounts
            .upsert_user_from_oidc("sub-pat-on", "oidc", refresh)
            .await
            .unwrap();
        assert_eq!(refreshed.email.as_deref(), Some("pat@example.test"));
        assert_eq!(refreshed.display_name.as_deref(), Some("Renamed Person"));

        // Link refusals and stale-struct race protection.
        assert!(matches!(
            accounts
                .link_oidc_identity(linked.id, "sub-x", "oidc")
                .await,
            Err(OidcError::AlreadyLinked)
        ));
        let taken = accounts
            .link_oidc_identity(local.id, "sub-pat-on", "oidc")
            .await;
        assert!(matches!(taken, Err(OidcError::IdentityTaken)), "{taken:?}");

        // Unlink blockers.
        assert_eq!(
            accounts.oidc_unlink_blocker(local.id, true).await.unwrap(),
            Some(OidcUnlinkBlocker::NotLinked)
        );
        assert!(matches!(
            accounts.unlink_oidc_identity(local.id, true).await,
            Err(OidcError::NotLinked)
        ));
        let sso_only = sub_only.id;
        assert_eq!(
            accounts.oidc_unlink_blocker(guest.id, true).await.unwrap(),
            Some(OidcUnlinkBlocker::NoLocalCredential)
        );
        assert_eq!(
            accounts.oidc_unlink_blocker(sso_only, true).await.unwrap(),
            Some(OidcUnlinkBlocker::NoLocalCredential)
        );
        assert!(matches!(
            accounts.unlink_oidc_identity(sso_only, true).await,
            Err(OidcError::NoLocalCredential)
        ));
        assert_eq!(
            accounts
                .oidc_unlink_blocker(linked.id, false)
                .await
                .unwrap(),
            Some(OidcUnlinkBlocker::LocalAuthDisabled)
        );
        assert!(matches!(
            accounts.unlink_oidc_identity(linked.id, false).await,
            Err(OidcError::LocalAuthDisabled)
        ));
        let unlinked = accounts
            .unlink_oidc_identity(linked.id, true)
            .await
            .unwrap();
        assert_eq!(unlinked.auth_type, mydia_accounts::AuthType::Local);
        assert!(matches!(
            accounts.unlink_oidc_identity(linked.id, true).await,
            Err(OidcError::NotLinked)
        ));
    }
}

async fn test_db_row(test_db: &TestDb, id: Uuid) -> users::Model {
    users::Entity::find_by_id(mydia_db::types::DbUuid(id))
        .one(test_db.db().conn())
        .await
        .unwrap()
        .unwrap()
}

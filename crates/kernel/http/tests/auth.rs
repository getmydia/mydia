#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::routing::{get, post};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::SystemClock;
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_events::EventBus;
use mydia_http::auth::{
    AdminUser, AuthFailure, Authenticator, Credentials, CurrentUser, MaybeUser,
};
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, api_router};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Default)]
struct Fake {
    calls: AtomicUsize,
}

fn principal(role: Role, method: AuthMethod) -> Principal {
    Principal::new(Uuid::nil(), role, Restrictions::default(), None, method)
}

#[async_trait]
impl Authenticator for Fake {
    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        // Deliberately order-agnostic and lowest-precedence first: the kernel
        // must hand over only the winning credential.
        if let Some(k) = c.api_key.as_deref() {
            return match k {
                "k-user" => Ok(Some(principal(Role::User, AuthMethod::ApiKey))),
                _ => Err(AuthFailure::InvalidApiKey),
            };
        }
        if let Some(b) = c.bearer.as_deref() {
            return match b {
                "b-admin" => Ok(Some(principal(Role::Admin, AuthMethod::Bearer))),
                _ => Err(AuthFailure::InvalidToken),
            };
        }
        match c.session.as_deref() {
            Some("s-user") => Ok(Some(principal(Role::User, AuthMethod::Session))),
            Some("s-expired") => Err(AuthFailure::TokenExpired),
            Some("s-limited") => Err(AuthFailure::RateLimited),
            _ => Ok(None),
        }
    }

    async fn calendar_feed(
        &self,
        _token: &str,
        _ip: std::net::IpAddr,
    ) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }

    async fn media_token(
        &self,
        _token: &str,
        _permission: mydia_core::auth::MediaPermission,
    ) -> Result<Principal, mydia_http::media_auth::MediaAuthFailure> {
        Err(mydia_http::media_auth::MediaAuthFailure::Invalid)
    }

    async fn stream_link(&self, _user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }
}

async fn who(MaybeUser(p): MaybeUser) -> String {
    p.map_or_else(|| "anon".to_owned(), |p| p.role.as_str().to_owned())
}
async fn me(CurrentUser(p): CurrentUser) -> String {
    p.role.as_str().to_owned()
}
async fn admin(_: AdminUser) -> &'static str {
    "admin"
}
async fn both(MaybeUser(_): MaybeUser, CurrentUser(p): CurrentUser) -> String {
    p.role.as_str().to_owned()
}
async fn write(_: CurrentUser) -> &'static str {
    "written"
}
async fn maybe_write(_: MaybeUser) -> &'static str {
    "maybe"
}
async fn public_write() -> &'static str {
    "public"
}

struct Demo;
impl Feature for Demo {
    fn name(&self) -> &'static str {
        "demo"
    }
    fn routes(&self) -> Router<AppState> {
        Router::new()
            .route("/who", get(who))
            .route("/me", get(me))
            .route("/admin", get(admin))
            .route("/both", get(both))
            .route("/write", post(write))
            .route("/maybe-write", post(maybe_write))
            .route("/public-write", post(public_write))
    }
}

async fn app() -> (Router, Arc<Fake>, TestDb) {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config = load(&opts, test_db.db()).await.unwrap();
    let fake = Arc::new(Fake::default());
    let mut services = ServicesBuilder::default();
    services.insert::<dyn Authenticator>(fake.clone()).unwrap();
    let state = AppState {
        db: test_db.db().clone(),
        events: EventBus::new(16),
        config: ConfigHandle::new(config, opts),
        clock: Arc::new(SystemClock),
        services: services.build(),
        settings: Arc::new(SettingsRegistry::default()),
    };
    let features: Vec<Arc<dyn Feature>> = vec![Arc::new(Demo)];
    (api_router(state, &features), fake, test_db)
}

async fn send(req: Request<Body>) -> (StatusCode, String, usize) {
    let (router, fake, _db) = app().await;
    let res = router.oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        String::from_utf8(bytes.to_vec()).unwrap(),
        fake.calls.load(Ordering::SeqCst),
    )
}

fn get_req(uri: &str) -> axum::http::request::Builder {
    Request::get(uri)
}

#[tokio::test]
async fn bearer_beats_session() {
    let req = get_req("/api/v1/demo/me")
        .header(header::COOKIE, "other=1; mydia_session=s-user")
        .header(header::AUTHORIZATION, "Bearer b-admin")
        .body(Body::empty())
        .unwrap();
    let (status, body, _) = send(req).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "admin");
}

/// The `/player` web player sends its session JWT as a bearer next to the
/// browser's cookie and never sends the CSRF header: the request is
/// bearer-authenticated, so it is exempt. A bad bearer is still a 401, not
/// a fallback to the cookie.
#[tokio::test]
async fn bearer_with_cookie_is_csrf_exempt() {
    let req = Request::post("/api/v1/demo/write")
        .header(header::COOKIE, "mydia_session=s-user")
        .header(header::AUTHORIZATION, "Bearer b-admin")
        .body(Body::empty())
        .unwrap();
    let (status, body, _) = send(req).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "written"));

    let req = Request::post("/api/v1/demo/write")
        .header(header::COOKIE, "mydia_session=s-user")
        .header(header::AUTHORIZATION, "Bearer bad")
        .body(Body::empty())
        .unwrap();
    let (status, _, _) = send(req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let req = Request::post("/api/v1/demo/write")
        .header(header::COOKIE, "mydia_session=s-user")
        .body(Body::empty())
        .unwrap();
    let (status, body, _) = send(req).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "cookie-only still needs CSRF"
    );
    assert!(body.contains("Missing CSRF header"), "{body}");
}

#[tokio::test]
async fn bearer_regex_is_case_insensitive_with_optional_colon() {
    for h in ["bearer b-admin", "BEARER:  b-admin"] {
        let req = get_req("/api/v1/demo/me")
            .header(header::AUTHORIZATION, h)
            .body(Body::empty())
            .unwrap();
        let (status, body, _) = send(req).await;
        assert_eq!(status, StatusCode::OK, "{h}");
        assert_eq!(body, "admin");
    }
}

#[tokio::test]
async fn invalid_bearer_is_401_with_elixir_body() {
    for uri in ["/api/v1/demo/me", "/api/v1/demo/who"] {
        let req = get_req(uri)
            .header(header::AUTHORIZATION, "Bearer bad")
            .body(Body::empty())
            .unwrap();
        let (status, body, _) = send(req).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            v,
            json!({"error":"Unauthorized","message":"Invalid authentication token"})
        );
    }
}

#[tokio::test]
async fn api_key_from_query_param_when_no_header() {
    let req = get_req("/api/v1/demo/me?x=1&api_key=k-user")
        .body(Body::empty())
        .unwrap();
    let (status, body, _) = send(req).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "user"));

    let req = get_req("/api/v1/demo/me?api_key=nope")
        .header("x-api-key", "k-user")
        .body(Body::empty())
        .unwrap();
    let (status, _, _) = send(req).await;
    assert_eq!(status, StatusCode::OK, "header beats query");

    let req = get_req("/api/v1/demo/me?api_key=zzz")
        .body(Body::empty())
        .unwrap();
    let (status, body, _) = send(req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["message"], "Invalid API key");
}

#[tokio::test]
async fn anonymous_current_user_is_401_with_elixir_body() {
    let req = get_req("/api/v1/demo/me").body(Body::empty()).unwrap();
    let (status, body, _) = send(req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        v,
        json!({"error":"Unauthorized","message":"You must be logged in to access this resource"})
    );
    let req = get_req("/api/v1/demo/who").body(Body::empty()).unwrap();
    let (status, body, _) = send(req).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "anon"));
}

#[tokio::test]
async fn user_on_admin_route_is_403_with_elixir_body() {
    let req = get_req("/api/v1/demo/admin")
        .header(header::COOKIE, "mydia_session=s-user")
        .body(Body::empty())
        .unwrap();
    let (status, body, _) = send(req).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        v,
        json!({"error":"Forbidden","message":"You do not have permission to access this resource"})
    );
    let req = get_req("/api/v1/demo/admin")
        .header(header::AUTHORIZATION, "Bearer b-admin")
        .body(Body::empty())
        .unwrap();
    let (status, _, _) = send(req).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn cookie_post_without_csrf_header_is_403() {
    let req = Request::post("/api/v1/demo/write")
        .header(header::COOKIE, "mydia_session=s-user")
        .body(Body::empty())
        .unwrap();
    let (status, body, _) = send(req).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        v,
        json!({"error":"Forbidden","message":"Missing CSRF header"})
    );
}

#[tokio::test]
async fn cookie_post_with_csrf_header_passes() {
    let req = Request::post("/api/v1/demo/write")
        .header(header::COOKIE, "mydia_session=s-user")
        .header("x-mydia-csrf", "1")
        .body(Body::empty())
        .unwrap();
    let (status, body, _) = send(req).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "written"));
}

#[tokio::test]
async fn bearer_post_without_csrf_header_passes() {
    let req = Request::post("/api/v1/demo/write")
        .header(header::AUTHORIZATION, "Bearer b-admin")
        .body(Body::empty())
        .unwrap();
    let (status, _, _) = send(req).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn get_with_cookie_needs_no_csrf_header() {
    let req = get_req("/api/v1/demo/me")
        .header(header::COOKIE, "mydia_session=s-user")
        .body(Body::empty())
        .unwrap();
    let (status, _, _) = send(req).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn authenticates_once_per_request() {
    let req = get_req("/api/v1/demo/both")
        .header(header::COOKIE, "mydia_session=s-user")
        .body(Body::empty())
        .unwrap();
    let (status, _, calls) = send(req).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(calls, 1);

    // The CSRF layer shares the cache with the handler's extractors.
    let req = Request::post("/api/v1/demo/write")
        .header(header::COOKIE, "mydia_session=s-user")
        .header("x-mydia-csrf", "1")
        .body(Body::empty())
        .unwrap();
    let (_, _, calls) = send(req).await;
    assert_eq!(calls, 1);
}

#[tokio::test]
async fn maybe_user_cookie_post_without_csrf_is_403() {
    let req = Request::post("/api/v1/demo/maybe-write")
        .header(header::COOKIE, "mydia_session=s-user")
        .body(Body::empty())
        .unwrap();
    let (status, body, _) = send(req).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("Missing CSRF header"));
}

#[tokio::test]
async fn expired_cookie_post_to_public_handler_reaches_handler() {
    let req = Request::post("/api/v1/demo/public-write")
        .header(header::COOKIE, "mydia_session=s-expired")
        .body(Body::empty())
        .unwrap();
    let (status, body, calls) = send(req).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "public"));
    assert_eq!(calls, 0);
}

#[tokio::test]
async fn bearer_beats_api_key() {
    let req = get_req("/api/v1/demo/me")
        .header(header::AUTHORIZATION, "Bearer b-admin")
        .header("x-api-key", "k-user")
        .body(Body::empty())
        .unwrap();
    let (status, body, _) = send(req).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "admin"));
}

#[tokio::test]
async fn expired_session_is_401_with_elixir_body() {
    let req = get_req("/api/v1/demo/who")
        .header(header::COOKIE, "mydia_session=s-expired")
        .body(Body::empty())
        .unwrap();
    let (status, body, _) = send(req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        v,
        json!({"error":"Unauthorized","message":"Your session has expired. Please log in again"})
    );
}

#[tokio::test]
async fn rate_limited_is_429_with_elixir_body() {
    let req = get_req("/api/v1/demo/who")
        .header(header::COOKIE, "mydia_session=s-limited")
        .body(Body::empty())
        .unwrap();
    let (status, body, _) = send(req).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        v,
        json!({"error":"Too Many Requests","message":"Rate limit exceeded"})
    );
}

#[test]
fn credentials_debug_redacts_secrets() {
    let c = Credentials {
        session: Some("session-secret".to_owned()),
        bearer: Some("bearer-secret".to_owned()),
        api_key: Some("mydia_ak_secretsecret".to_owned()),
        ip: "10.1.2.3".parse().unwrap(),
    };
    let shown = format!("{c:?}");
    for secret in ["session-secret", "bearer-secret", "mydia_ak_secretsecret"] {
        assert!(!shown.contains(secret), "{shown}");
    }
    assert!(
        shown.contains("<redacted>") && shown.contains("10.1.2.3"),
        "{shown}"
    );
    let empty = Credentials {
        session: None,
        bearer: None,
        api_key: None,
        ip: "10.1.2.3".parse().unwrap(),
    };
    assert!(!format!("{empty:?}").contains("<redacted>"));
}

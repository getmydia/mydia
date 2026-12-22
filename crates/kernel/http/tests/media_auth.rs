//! The media extractors (`StreamUser`, `DownloadUser`) against a fake
//! authenticator: where a media token is read, when it is ignored, and the
//! Elixir `MediaAuth` responses.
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
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::SystemClock;
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_events::EventBus;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials, CurrentUser};
use mydia_http::media_auth::{DownloadUser, MediaAuthFailure, MediaUser, StreamUser};
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, api_router};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

const DEVICE: Uuid = Uuid::from_u128(0x2222);

#[derive(Default)]
struct Fake {
    media_calls: AtomicUsize,
}

fn user(method: AuthMethod) -> Principal {
    Principal::new(
        Uuid::from_u128(1),
        Role::User,
        Restrictions::default(),
        None,
        method,
    )
}

#[async_trait]
impl Authenticator for Fake {
    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        if let Some(session) = c.session.as_deref() {
            return match session {
                "s-user" => Ok(Some(user(AuthMethod::Session))),
                _ => Err(AuthFailure::InvalidToken),
            };
        }
        if let Some(bearer) = c.bearer.as_deref() {
            return match bearer {
                "access-user" => Ok(Some(user(AuthMethod::Bearer))),
                "access-expired" => Err(AuthFailure::TokenExpired),
                // Media tokens, like anything else, fail as access tokens.
                _ => Err(AuthFailure::InvalidToken),
            };
        }
        match c.api_key.as_deref() {
            Some("k-user") => Ok(Some(user(AuthMethod::ApiKey))),
            Some(_) => Err(AuthFailure::InvalidApiKey),
            None => Ok(None),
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
        token: &str,
        permission: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        self.media_calls.fetch_add(1, Ordering::SeqCst);
        let permissions: &[MediaPermission] = match token {
            "m-all" => &[
                MediaPermission::Stream,
                MediaPermission::Download,
                MediaPermission::Thumbnails,
            ],
            "m-stream" => &[MediaPermission::Stream],
            "m-revoked" => return Err(MediaAuthFailure::DeviceRevoked),
            "m-deleted" => return Err(MediaAuthFailure::InvalidDevice),
            "m-off" => return Err(MediaAuthFailure::RemoteAccessDisabled),
            "m-expired" => return Err(MediaAuthFailure::Expired),
            _ => return Err(MediaAuthFailure::Invalid),
        };
        if !permissions.contains(&permission) {
            return Err(MediaAuthFailure::InsufficientPermissions);
        }
        Ok(user(AuthMethod::MediaToken).with_device(Some(DEVICE)))
    }

    async fn stream_link(&self, _user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }
}

fn describe(p: &Principal) -> String {
    format!(
        "{:?} {}",
        p.method,
        p.device_id
            .map_or_else(|| "-".to_owned(), |d| d.to_string())
    )
}

async fn stream(MediaUser(p): StreamUser) -> String {
    describe(&p)
}
async fn download(MediaUser(p): DownloadUser) -> String {
    describe(&p)
}
async fn me(CurrentUser(p): CurrentUser) -> String {
    describe(&p)
}

struct Demo;
impl Feature for Demo {
    fn name(&self) -> &'static str {
        "demo"
    }
    fn routes(&self) -> Router<AppState> {
        Router::new()
            .route("/stream", get(stream))
            .route("/stream-post", post(stream))
            .route("/download", get(download))
            .route("/me", get(me))
    }
}

struct Resp {
    status: StatusCode,
    body: String,
    media_calls: usize,
}

impl Resp {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

async fn send(req: Request<Body>) -> Resp {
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
    let res = api_router(state, &features).oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    Resp {
        status,
        body: String::from_utf8(bytes.to_vec()).unwrap(),
        media_calls: fake.media_calls.load(Ordering::SeqCst),
    }
}

async fn get_with(uri: &str, headers: &[(header::HeaderName, &str)]) -> Resp {
    let mut req = Request::get(uri);
    for (name, value) in headers {
        req = req.header(name, *value);
    }
    send(req.body(Body::empty()).unwrap()).await
}

fn bearer(token: &str) -> (header::HeaderName, String) {
    (header::AUTHORIZATION, format!("Bearer {token}"))
}

async fn get_bearer(uri: &str, token: &str) -> Resp {
    let (name, value) = bearer(token);
    get_with(uri, &[(name, value.as_str())]).await
}

fn media_device() -> String {
    format!("MediaToken {DEVICE}")
}

#[tokio::test]
async fn media_token_via_query_on_stream_route() {
    let res = get_with("/api/v1/demo/stream?x=1&token=m-all", &[]).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert_eq!(res.body, media_device());
}

#[tokio::test]
async fn media_token_via_bearer_on_stream_route() {
    let res = get_bearer("/api/v1/demo/stream", "m-all").await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert_eq!(res.body, media_device());

    // The bearer is the token even when a query token is present too.
    let res = get_bearer("/api/v1/demo/stream?token=m-all", "m-revoked").await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn access_token_wins_over_media_token() {
    let res = get_bearer("/api/v1/demo/stream?token=m-all", "access-user").await;
    assert_eq!(
        (res.status, res.body.as_str()),
        (StatusCode::OK, "Bearer -")
    );
    assert_eq!(res.media_calls, 0);

    // A bearer wins over the cookie, so a media-token bearer sent with a
    // session cookie is the device's media token, not the session.
    let (name, value) = bearer("m-all");
    let res = get_with(
        "/api/v1/demo/stream",
        &[
            (name, value.as_str()),
            (header::COOKIE, "mydia_session=s-user"),
        ],
    )
    .await;
    assert_eq!((res.status, res.body), (StatusCode::OK, media_device()));
    assert_eq!(res.media_calls, 1);

    // The session cookie alone still authenticates.
    let res = get_with(
        "/api/v1/demo/stream?token=m-all",
        &[(header::COOKIE, "mydia_session=s-user")],
    )
    .await;
    assert_eq!(
        (res.status, res.body.as_str()),
        (StatusCode::OK, "Session -")
    );
    assert_eq!(res.media_calls, 0);

    let res = get_with(
        "/api/v1/demo/stream?token=m-revoked",
        &[("x-api-key".parse().unwrap(), "k-user")],
    )
    .await;
    assert_eq!(
        (res.status, res.body.as_str()),
        (StatusCode::OK, "ApiKey -")
    );
    assert_eq!(res.media_calls, 0);
}

#[tokio::test]
async fn media_token_rejected_on_current_user_route() {
    let res = get_bearer("/api/v1/demo/me", "m-all").await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        res.json(),
        json!({"error":"Unauthorized","message":"Invalid authentication token"})
    );
    let res = get_with("/api/v1/demo/me?token=m-all", &[]).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        res.json(),
        json!({"error":"Unauthorized","message":"You must be logged in to access this resource"})
    );
    assert_eq!(res.media_calls, 0);
}

#[tokio::test]
async fn download_permission_required_for_download_user() {
    let res = get_bearer("/api/v1/demo/download", "m-stream").await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    assert_eq!(
        res.json(),
        json!({"error":"Forbidden","message":"Insufficient permissions"})
    );
    let res = get_bearer("/api/v1/demo/stream", "m-stream").await;
    assert_eq!(res.status, StatusCode::OK);
    let res = get_with("/api/v1/demo/download?token=m-all", &[]).await;
    assert_eq!((res.status, res.body), (StatusCode::OK, media_device()));
}

#[tokio::test]
async fn revoked_device_is_403() {
    let res = get_bearer("/api/v1/demo/stream", "m-revoked").await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    assert_eq!(
        res.json(),
        json!({"error":"Forbidden","message":"Device access revoked"})
    );
}

#[tokio::test]
async fn deleted_device_is_401_invalid_device() {
    let res = get_with("/api/v1/demo/stream?token=m-deleted", &[]).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        res.json(),
        json!({"error":"Unauthorized","message":"Invalid device"})
    );
}

#[tokio::test]
async fn remote_access_off_is_403() {
    let res = get_with("/api/v1/demo/stream?token=m-off", &[]).await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    assert_eq!(
        res.json(),
        json!({"error":"Forbidden","message":"Remote access is disabled on this server"})
    );
}

#[tokio::test]
async fn expired_media_token_is_401() {
    let res = get_bearer("/api/v1/demo/stream", "m-expired").await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        res.json(),
        json!({"error":"Unauthorized","message":"Token expired"})
    );
    let res = get_with("/api/v1/demo/stream?token=garbage", &[]).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        res.json(),
        json!({"error":"Unauthorized","message":"Invalid token"})
    );
}

#[tokio::test]
async fn anonymous_stream_request_is_elixir_401() {
    let res = get_with("/api/v1/demo/stream?token=", &[]).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        res.json(),
        json!({"error":"Unauthorized","message":"You must be logged in to access this resource"})
    );
    assert_eq!(res.media_calls, 0);
}

#[tokio::test]
async fn failed_regular_credential_without_media_token_keeps_its_error() {
    let res = get_bearer("/api/v1/demo/stream", "access-expired").await;
    // The bearer is still tried as a media token, and fails as one.
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    assert_eq!(res.media_calls, 1);

    let res = get_with(
        "/api/v1/demo/stream",
        &[(header::COOKIE, "mydia_session=bad")],
    )
    .await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        res.json(),
        json!({"error":"Unauthorized","message":"Invalid authentication token"})
    );
    assert_eq!(res.media_calls, 0);
}

#[tokio::test]
async fn invalid_api_key_is_not_retried_as_media_token() {
    let res = get_with("/api/v1/demo/stream?api_key=nope&token=m-all", &[]).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        res.json(),
        json!({"error":"Unauthorized","message":"Invalid API key"})
    );
    assert_eq!(res.media_calls, 0);
}

#[tokio::test]
async fn media_token_post_is_csrf_exempt_but_cookie_post_is_not() {
    let req = Request::post("/api/v1/demo/stream-post?token=m-all")
        .body(Body::empty())
        .unwrap();
    let res = send(req).await;
    assert_eq!((res.status, res.body), (StatusCode::OK, media_device()));

    let req = Request::post("/api/v1/demo/stream-post")
        .header(header::COOKIE, "mydia_session=s-user")
        .body(Body::empty())
        .unwrap();
    let res = send(req).await;
    assert_eq!(res.status, StatusCode::FORBIDDEN);
    assert_eq!(
        res.json(),
        json!({"error":"Forbidden","message":"Missing CSRF header"})
    );
}

//! `/player` (the Flutter web build) and the `ENABLE_PLAYER` switch, over a
//! temporary build directory and a fake authenticator.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::routing::get;
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::SystemClock;
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_events::EventBus;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials, SessionProfile, SessionProfiles};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature};
use mydia_streaming::{StreamingFeature, player_switch};
use tower::ServiceExt as _;
use uuid::Uuid;

const USER: Uuid = Uuid::from_u128(7);
const INDEX: &str =
    "<html><head>\n  <script src=\"flutter_bootstrap.js\" async></script>\n</head></html>\n";

struct Fake;

#[async_trait]
impl Authenticator for Fake {
    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        match c.session.as_deref() {
            Some("s-user") => Ok(Some(Principal::new(
                USER,
                Role::User,
                Restrictions::default(),
                None,
                AuthMethod::Session,
            ))),
            Some(_) => Err(AuthFailure::InvalidToken),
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
        _token: &str,
        _permission: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        Err(MediaAuthFailure::Invalid)
    }

    async fn stream_link(&self, _user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }
}

#[async_trait]
impl SessionProfiles for Fake {
    async fn profile(
        &self,
        user_id: Uuid,
        accept_language: Option<&str>,
    ) -> Result<Option<SessionProfile>, String> {
        assert_eq!(user_id, USER);
        Ok(Some(SessionProfile {
            username: Some("ann</script><b>".to_owned()),
            locale: accept_language.unwrap_or("en").to_owned(),
        }))
    }

    fn issue_session_token(&self, _user_id: Uuid) -> String {
        "fresh".to_owned()
    }
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Reply {
    fn header(&self, name: header::HeaderName) -> &str {
        self.headers.get(name).unwrap().to_str().unwrap()
    }
}

struct App {
    router: Router,
    dir: tempfile::TempDir,
    _db: TestDb,
}

impl App {
    async fn new(with_build: bool) -> App {
        let dir = tempfile::tempdir().unwrap();
        if with_build {
            std::fs::write(dir.path().join("index.html"), INDEX).unwrap();
            std::fs::write(dir.path().join("main.dart.js"), "console.log(1);").unwrap();
        }
        // Set even without a build: unset would serve one compiled into the crate.
        let env = HashMap::from([(
            "MYDIA_PLAYER_WEB_DIR".to_owned(),
            dir.path().to_str().unwrap().to_owned(),
        )]);
        let db = TestDb::migrated(Backend::Sqlite).await;
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env,
        };
        let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
        let fake = Arc::new(Fake);
        let mut services = ServicesBuilder::default();
        services.insert::<dyn Authenticator>(fake.clone()).unwrap();
        services.insert::<dyn SessionProfiles>(fake).unwrap();
        let state = AppState {
            db: db.db().clone(),
            events: EventBus::new(16),
            config,
            clock: Arc::new(SystemClock),
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };
        let router = Router::new()
            .merge(StreamingFeature.browser_routes())
            .route("/api/graphql", get(|| async { "ok" }))
            .with_state(state)
            .layer(player_switch::layer());
        App {
            router,
            dir,
            _db: db,
        }
    }

    async fn get(&self, uri: &str, headers: &[(&str, &str)]) -> Reply {
        let mut req = Request::get(uri);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let res = self
            .router
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        Reply {
            status,
            headers,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        }
    }

    async fn signed_in(&self, uri: &str) -> Reply {
        self.get(uri, &[("cookie", "mydia_session=s-user")]).await
    }
}

#[tokio::test]
async fn index_injects_config_before_bootstrap() {
    let app = App::new(true).await;
    let res = app
        .get(
            "/player",
            &[
                ("cookie", "mydia_session=s-user"),
                ("accept-language", "pt_BR"),
            ],
        )
        .await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert_eq!(res.header(header::CACHE_CONTROL), "no-store");
    assert!(res.header(header::CONTENT_TYPE).starts_with("text/html"));
    let config = res.body.find("window.mydiaConfig = ").unwrap();
    let bootstrap = res
        .body
        .find("<script src=\"flutter_bootstrap.js\"")
        .unwrap();
    assert!(config < bootstrap, "{}", res.body);
    assert!(
        res.body
            .contains("window.mydiaInitialHash = window.location.hash")
    );
    let line = res.body[config..].lines().next().unwrap();
    let json = line
        .strip_prefix("window.mydiaConfig = ")
        .and_then(|l| l.strip_suffix(';'))
        .unwrap();
    let value: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(
        value,
        serde_json::json!({
            "authenticated": true,
            "token": "s-user",
            "userId": USER.to_string(),
            "username": "ann</script><b>",
            "embedMode": true,
            "locale": "pt_BR",
        })
    );
    // Embedded in a script: a username cannot close it.
    assert!(!json.contains('<') && !json.contains('>'), "{json}");
    // The page itself is not repeated.
    assert_eq!(res.body.matches("flutter_bootstrap.js").count(), 1);
}

#[tokio::test]
async fn asset_etag_and_304() {
    let app = App::new(true).await;
    let res = app.get("/player/main.dart.js", &[]).await;
    assert_eq!(res.status, StatusCode::OK);
    assert_eq!(res.body, "console.log(1);");
    assert_eq!(res.header(header::CACHE_CONTROL), "no-cache");
    assert!(
        res.header(header::CONTENT_TYPE)
            .starts_with("text/javascript")
    );
    let etag = res.header(header::ETAG).to_owned();
    // `"` + first 32 hex characters of the file's SHA-256 + `"`.
    assert_eq!(etag.len(), 34, "{etag}");
    assert!(etag.starts_with('"') && etag.ends_with('"'));
    assert!(etag[1..33].bytes().all(|b| b.is_ascii_hexdigit()));

    let res = app
        .get("/player/main.dart.js", &[("if-none-match", &etag)])
        .await;
    assert_eq!(res.status, StatusCode::NOT_MODIFIED);
    assert!(res.body.is_empty());
    assert_eq!(res.header(header::ETAG), etag);

    // Changed bytes, new validator.
    std::fs::write(app.dir.path().join("main.dart.js"), "console.log(2);").unwrap();
    let res = app
        .get("/player/main.dart.js", &[("if-none-match", &etag)])
        .await;
    assert_eq!(res.status, StatusCode::OK);
    assert_ne!(res.header(header::ETAG), etag);
}

#[tokio::test]
async fn gzip_sibling_is_served_when_accepted() {
    let app = App::new(true).await;
    let mut gz = std::fs::File::create(app.dir.path().join("main.dart.js.gz")).unwrap();
    gz.write_all(b"GZ").unwrap();
    let res = app
        .get("/player/main.dart.js", &[("accept-encoding", "br, gzip")])
        .await;
    assert_eq!(res.body, "GZ");
    assert_eq!(res.header(header::CONTENT_ENCODING), "gzip");
    assert!(
        res.header(header::CONTENT_TYPE)
            .starts_with("text/javascript")
    );
    let res = app
        .get("/player/main.dart.js", &[("accept-encoding", "identity")])
        .await;
    assert_eq!(res.body, "console.log(1);");
    assert!(res.headers.get(header::CONTENT_ENCODING).is_none());
}

#[tokio::test]
async fn unknown_path_serves_index() {
    let app = App::new(true).await;
    for uri in [
        "/player/",
        "/player/movies/123",
        "/player/../etc/passwd",
        "/player/%2e%2e/x",
    ] {
        let res = app.signed_in(uri).await;
        assert_eq!(res.status, StatusCode::OK, "{uri}");
        assert_eq!(res.header(header::CACHE_CONTROL), "no-store", "{uri}");
        assert!(res.body.contains("window.mydiaConfig"), "{uri}");
    }
    // `index.html` itself is the shell too, never the raw file.
    let res = app.signed_in("/player/index.html").await;
    assert!(res.body.contains("window.mydiaConfig"));
    // A bad session never reaches the shell.
    let res = app
        .get("/player/x", &[("cookie", "mydia_session=bad")])
        .await;
    assert_eq!(res.status, StatusCode::FOUND);
}

#[tokio::test]
async fn no_build_dir_is_404() {
    let app = App::new(false).await;
    for uri in ["/player", "/player/", "/player/main.dart.js", "/player/x/y"] {
        assert_eq!(
            app.signed_in(uri).await.status,
            StatusCode::NOT_FOUND,
            "{uri}"
        );
    }
    // A directory without index.html is no build either.
    let empty = App::new(true).await;
    std::fs::remove_file(empty.dir.path().join("index.html")).unwrap();
    for uri in ["/player", "/player/main.dart.js"] {
        assert_eq!(
            empty.signed_in(uri).await.status,
            StatusCode::NOT_FOUND,
            "{uri}"
        );
    }
}

#[tokio::test]
async fn anonymous_redirects_to_login() {
    let app = App::new(true).await;
    for uri in ["/player", "/player/movies/1"] {
        let res = app.get(uri, &[]).await;
        assert_eq!(res.status, StatusCode::FOUND, "{uri}");
        assert_eq!(res.header(header::LOCATION), "/auth/login?next=/player");
    }
}

#[tokio::test]
async fn player_disabled_404s_graphql_and_player() {
    let app = App::new(true).await;
    assert_eq!(app.get("/api/graphql", &[]).await.status, StatusCode::OK);

    player_switch::set_for_test(false);
    let res = app.get("/api/graphql", &[]).await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    assert_eq!(res.header(header::CONTENT_TYPE), "application/json");
    let body: serde_json::Value = serde_json::from_str(&res.body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"errors": [{
            "message": "The player is disabled on this server.",
            "extensions": {"code": "PLAYER_DISABLED"},
        }]})
    );
    for uri in ["/player", "/player/main.dart.js", "/player/x"] {
        let res = app.signed_in(uri).await;
        assert_eq!(res.status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(res.header(header::CONTENT_TYPE), "text/plain");
        assert_eq!(res.body, "Not Found");
    }

    player_switch::set_for_test(true);
    assert_eq!(app.signed_in("/player").await.status, StatusCode::OK);
}

#[test]
fn player_paths_match_whole_segments() {
    for path in [
        "/player",
        "/player/x",
        "/api/graphql",
        "/api/graphiql",
        "/api/v1/stream/file/1",
        "/api/v1/hls/abc/master.m3u8",
        "/api/v1/playback/1",
        "/api/v1/download/file/1",
        "/api/v1/media/7/thumbnails.vtt",
        "/api/v1/media/7/thumbnails.jpg",
        "/api/player/v1/sync",
        "/api/v1/streaming/dashboard",
        "/api/v1/streaming/jobs/7",
        "/api/v1/streaming/items/7/transcodes",
        "/api/v1/streaming/files/7/transcodes",
        "/api/v1/remote-access/claims",
    ] {
        assert!(player_switch::is_player_path(path), "{path}");
    }
    for path in [
        "/",
        "/players",
        "/api/v1/streaming/stream-link",
        "/stream/token/film.mkv",
        "/api/v1/downloads",
        "/api/v1/media/7",
        "/api/v1/media/7/files",
        "/api/v1/subtitles/1",
        "/api/v1/remote-access/tailscale",
        "/api/player",
    ] {
        assert!(!player_switch::is_player_path(path), "{path}");
    }
}

#[test]
fn env_values() {
    assert_eq!(player_switch::parse(None), Ok(true));
    assert_eq!(player_switch::parse(Some("")), Ok(true));
    assert_eq!(player_switch::parse(Some("true")), Ok(true));
    assert_eq!(player_switch::parse(Some("1")), Ok(true));
    assert_eq!(player_switch::parse(Some("false")), Ok(false));
    assert_eq!(player_switch::parse(Some("0")), Ok(false));
    assert!(player_switch::parse(Some("off")).is_err());
}

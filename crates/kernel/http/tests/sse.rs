#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::SystemClock;
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_events::{Audience, Event, EventBus};
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, api_router};
use serde::Serialize;
use tower::ServiceExt;
use uuid::Uuid;

/// Bearer `admin` is an admin; `user-<n>` is a user whose id is `uid(n)`.
struct Fake;

fn uid(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

#[async_trait]
impl Authenticator for Fake {
    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        let make =
            |id, role| Principal::new(id, role, Restrictions::default(), None, AuthMethod::Bearer);
        match c.bearer.as_deref() {
            Some("admin") => Ok(Some(make(uid(100), Role::Admin))),
            Some("user-1") => Ok(Some(make(uid(1), Role::User))),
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
        _permission: mydia_core::auth::MediaPermission,
    ) -> Result<Principal, mydia_http::media_auth::MediaAuthFailure> {
        Err(mydia_http::media_auth::MediaAuthFailure::Invalid)
    }

    async fn stream_link(&self, _user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }
}

#[derive(Clone, Serialize)]
struct Ev {
    n: u32,
    #[serde(skip)]
    audience: Audience,
}

macro_rules! topic {
    ($name:ident, $t:literal) => {
        #[derive(Clone, Serialize)]
        struct $name(Ev);
        impl Event for $name {
            const TOPIC: &'static str = $t;
            fn audience(&self) -> Audience {
                self.0.audience
            }
        }
    };
}
topic!(A, "a");
topic!(B, "b");

fn a(n: u32, audience: Audience) -> A {
    A(Ev { n, audience })
}

struct Harness {
    router: Router,
    bus: EventBus,
    _db: TestDb,
}

async fn harness(capacity: usize) -> Harness {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config = load(&opts, test_db.db()).await.unwrap();
    let mut services = ServicesBuilder::default();
    services
        .insert::<dyn Authenticator>(Arc::new(Fake))
        .unwrap();
    let bus = EventBus::new(capacity);
    let state = AppState {
        db: test_db.db().clone(),
        events: bus.clone(),
        config: ConfigHandle::new(config, opts),
        clock: Arc::new(SystemClock),
        services: services.build(),
        settings: Arc::new(SettingsRegistry::default()),
    };
    let features: Vec<Arc<dyn Feature>> = vec![];
    Harness {
        router: api_router(state, &features),
        bus,
        _db: test_db,
    }
}

async fn open(h: &Harness, uri: &str, bearer: &str) -> axum::response::Response {
    let req = Request::get(uri)
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .body(Body::empty())
        .unwrap();
    h.router.clone().oneshot(req).await.unwrap()
}

/// Reads body frames until `done(accumulated)` holds, failing after 5 s.
async fn read_until(res: axum::response::Response, done: impl Fn(&str) -> bool) -> String {
    let mut body = res.into_body();
    let mut acc = String::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !done(&acc) {
            let frame = body.frame().await.expect("stream ended").unwrap();
            if let Ok(data) = frame.into_data() {
                acc.push_str(std::str::from_utf8(&data).unwrap());
            }
        }
    })
    .await
    .expect("timed out waiting for SSE frames");
    acc
}

#[tokio::test]
async fn streams_only_requested_topics() {
    let h = harness(16).await;
    let res = open(&h, "/api/v1/events?topics=b,,", "user-1").await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers().get(header::CONTENT_TYPE).unwrap(),
        "text/event-stream"
    );
    // nginx buffers a proxied response unless it says otherwise.
    assert_eq!(res.headers().get("x-accel-buffering").unwrap(), "no");
    h.bus.publish(a(1, Audience::Everyone));
    h.bus.publish(B(Ev {
        n: 2,
        audience: Audience::Everyone,
    }));
    let out = read_until(res, |s| s.contains("event: b")).await;
    assert!(!out.contains("event: a"), "{out}");
    assert!(out.contains(r#""topic":"b""#), "{out}");
    assert!(out.contains(r#""payload":"#), "{out}");
    assert!(out.contains(r#""at":"#), "{out}");
}

#[tokio::test]
async fn no_topics_param_streams_everything() {
    let h = harness(16).await;
    let res = open(&h, "/api/v1/events", "user-1").await;
    h.bus.publish(a(1, Audience::Everyone));
    h.bus.publish(B(Ev {
        n: 2,
        audience: Audience::Everyone,
    }));
    let out = read_until(res, |s| s.contains("event: b")).await;
    assert!(out.contains("event: a"), "{out}");
}

#[tokio::test]
async fn audience_filters_by_role_and_user() {
    let h = harness(16).await;
    // Sentinel (Everyone, n=99) marks the end of what a viewer can see.
    let publish_all = |h: &Harness| {
        h.bus.publish(a(1, Audience::MinRole(Role::Admin)));
        h.bus
            .publish(a(2, Audience::UserOrMinRole(uid(1), Role::Admin)));
        h.bus
            .publish(a(3, Audience::UserOrMinRole(uid(2), Role::Admin)));
        h.bus.publish(a(99, Audience::Everyone));
    };
    let user = open(&h, "/api/v1/events", "user-1").await;
    let admin = open(&h, "/api/v1/events", "admin").await;
    publish_all(&h);

    let user_out = read_until(user, |s| s.contains(r#""n":99"#)).await;
    assert!(
        !user_out.contains(r#""n":1,"#) && !user_out.contains(r#""n":1}"#),
        "{user_out}"
    );
    assert!(user_out.contains(r#""n":2"#), "{user_out}");
    assert!(!user_out.contains(r#""n":3"#), "{user_out}");

    let admin_out = read_until(admin, |s| s.contains(r#""n":99"#)).await;
    for n in ["1", "2", "3"] {
        assert!(admin_out.contains(&format!(r#""n":{n}"#)), "{admin_out}");
    }
}

#[tokio::test]
async fn nobody_audience_is_never_streamed() {
    let h = harness(16).await;
    let res = open(&h, "/api/v1/events", "admin").await;
    h.bus.publish(a(1, Audience::Nobody));
    h.bus.publish(a(99, Audience::Everyone));
    let out = read_until(res, |s| s.contains(r#""n":99"#)).await;
    assert!(!out.contains(r#""n":1"#), "{out}");
}

#[tokio::test]
async fn lag_sends_resync() {
    let h = harness(2).await;
    let res = open(&h, "/api/v1/events", "user-1").await;
    for n in 0..5 {
        h.bus.publish(a(n, Audience::Everyone));
    }
    let out = read_until(res, |s| s.contains(r#""n":4"#)).await;
    assert!(out.contains("event: resync\ndata: {}"), "{out}");
}

#[tokio::test]
async fn anonymous_is_401() {
    let h = harness(16).await;
    let req = Request::get("/api/v1/events").body(Body::empty()).unwrap();
    let res = h.router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

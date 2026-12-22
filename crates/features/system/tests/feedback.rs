//! `Mydia.Feedback`: the setting gate, the payload sent to the relay and the
//! sender's status handling.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Json;
use axum::Router;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::IntoResponse as _;
use axum::routing::post;
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_system::feedback::sender::{self, SendError};
use mydia_system::feedback::{FeedbackInput, enabled, send};
use mydia_system::hooks::InstanceIdentity;
use serde_json::{Value, json};
use uuid::Uuid;

struct Relay {
    url: String,
    hits: Arc<Mutex<Vec<Value>>>,
}

async fn relay(status: StatusCode, body: Value, retry_after: Option<&'static str>) -> Relay {
    let hits = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&hits);
    let router = Router::new().route(
        "/feedback",
        post(move |Json(payload): Json<Value>| {
            let captured = Arc::clone(&captured);
            let body = body.clone();
            async move {
                captured.lock().unwrap().push(payload);
                let mut reply = (status, Json(body)).into_response();
                if let Some(value) = retry_after {
                    reply
                        .headers_mut()
                        .insert(header::RETRY_AFTER, HeaderValue::from_static(value));
                }
                reply
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Relay {
        url: format!("http://127.0.0.1:{port}"),
        hits,
    }
}

impl Relay {
    fn hits(&self) -> Vec<Value> {
        self.hits.lock().unwrap().clone()
    }
}

async fn config(test_db: &TestDb, env: &[(&str, &str)]) -> ConfigHandle {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: env
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect::<HashMap<_, _>>(),
    };
    ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts)
}

async fn set_feedback_setting_row(test_db: &TestDb, value: &str) {
    let id = Uuid::new_v4();
    execute_all(
        test_db.db(),
        &[
            "DELETE FROM config_settings WHERE key = 'feedback.enabled'",
            &format!(
                "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
                 VALUES ('{id}', 'feedback.enabled', '{value}', 'feedback', \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"
            ),
        ],
    )
    .await;
}

struct Identity;

#[async_trait]
impl InstanceIdentity for Identity {
    async fn instance_id(&self) -> Option<String> {
        Some("instance-123".to_owned())
    }
}

#[tokio::test]
async fn feedback_setting_defaults_on_and_reads_a_stored_false_row() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let cfg = config(&test_db, &[]).await;
        assert!(enabled(&cfg.current()), "{backend:?}");

        set_feedback_setting_row(&test_db, "false").await;
        let cfg = config(&test_db, &[]).await;
        assert!(!enabled(&cfg.current()), "{backend:?}");

        set_feedback_setting_row(&test_db, "true").await;
        let cfg = config(&test_db, &[]).await;
        assert!(enabled(&cfg.current()), "{backend:?}");
    }
}

#[tokio::test]
async fn send_posts_elixir_payload_with_version_and_instance_id() {
    let relay = relay(
        StatusCode::CREATED,
        json!({"status": "created", "id": "feedback-1"}),
        None,
    )
    .await;
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let cfg = config(&test_db, &[("METADATA_RELAY_URL", &relay.url)]).await;

    let id = send(
        &cfg.current(),
        None,
        FeedbackInput {
            feedback_type: Some("bug".to_owned()),
            message: Some("Playback froze".to_owned()),
            contact: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(id, "feedback-1");

    let hits = relay.hits();
    assert_eq!(hits.len(), 1);
    assert_eq!(
        hits[0],
        json!({
            "type": "bug",
            "message": "Playback froze",
            "contact": null,
            "instance_id": null,
            "mydia_version": mydia_system::compat::server_version(),
        })
    );

    let id = send(
        &cfg.current(),
        Some(&Identity),
        FeedbackInput {
            feedback_type: Some("idea".to_owned()),
            message: Some("Dark mode".to_owned()),
            contact: Some("me@example.com".to_owned()),
        },
    )
    .await
    .unwrap();
    assert_eq!(id, "feedback-1");
    let hits = relay.hits();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[1]["instance_id"], "instance-123");
    assert_eq!(hits[1]["contact"], "me@example.com");
    assert_eq!(
        hits[1]["mydia_version"],
        mydia_system::compat::server_version()
    );
}

#[tokio::test]
async fn sender_returns_the_relay_id_and_maps_rejections() {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let payload = json!({"type": "bug", "message": "Bug"});

    let created = relay(
        StatusCode::CREATED,
        json!({"status": "created", "id": "feedback-1"}),
        None,
    )
    .await;
    let cfg = config(&test_db, &[("METADATA_RELAY_URL", &created.url)]).await;
    assert_eq!(
        sender::post(&cfg.current(), &payload).await,
        Ok("feedback-1".to_owned())
    );

    let unnamed = relay(StatusCode::CREATED, json!({"status": "created"}), None).await;
    let cfg = config(&test_db, &[("METADATA_RELAY_URL", &unnamed.url)]).await;
    assert_eq!(
        sender::post(&cfg.current(), &payload).await,
        Ok("unknown".to_owned())
    );

    let nested_errors = relay(
        StatusCode::BAD_REQUEST,
        json!({"error": "Validation failed", "errors": ["Missing required field: type"]}),
        None,
    )
    .await;
    let cfg = config(&test_db, &[("METADATA_RELAY_URL", &nested_errors.url)]).await;
    assert_eq!(
        sender::post(&cfg.current(), &payload).await,
        Err(SendError::ValidationError(json!([
            "Missing required field: type"
        ])))
    );

    let plain_error = relay(
        StatusCode::BAD_REQUEST,
        json!({"error": "Validation failed"}),
        None,
    )
    .await;
    let cfg = config(&test_db, &[("METADATA_RELAY_URL", &plain_error.url)]).await;
    assert_eq!(
        sender::post(&cfg.current(), &payload).await,
        Err(SendError::ValidationError(
            json!({"error": "Validation failed"})
        ))
    );

    let limited = relay(
        StatusCode::TOO_MANY_REQUESTS,
        json!({"error": "Too many requests"}),
        Some("60"),
    )
    .await;
    let cfg = config(&test_db, &[("METADATA_RELAY_URL", &limited.url)]).await;
    assert_eq!(
        sender::post(&cfg.current(), &payload).await,
        Err(SendError::RateLimited {
            retry_after: Some(60)
        })
    );

    let limited_without_header = relay(
        StatusCode::TOO_MANY_REQUESTS,
        json!({"error": "Too many requests"}),
        None,
    )
    .await;
    let cfg = config(
        &test_db,
        &[("METADATA_RELAY_URL", &limited_without_header.url)],
    )
    .await;
    assert_eq!(
        sender::post(&cfg.current(), &payload).await,
        Err(SendError::RateLimited { retry_after: None })
    );

    for status in [StatusCode::NOT_FOUND, StatusCode::SERVICE_UNAVAILABLE] {
        let unavailable = relay(status, json!({"error": "unavailable"}), None).await;
        let cfg = config(&test_db, &[("METADATA_RELAY_URL", &unavailable.url)]).await;
        assert_eq!(
            sender::post(&cfg.current(), &payload).await,
            Err(SendError::ServiceUnavailable),
            "{status}"
        );
    }

    let other = relay(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "nope"}),
        None,
    )
    .await;
    let cfg = config(&test_db, &[("METADATA_RELAY_URL", &other.url)]).await;
    assert_eq!(
        sender::post(&cfg.current(), &payload).await,
        Err(SendError::HttpError {
            status: 500,
            body: json!({"error": "nope"})
        })
    );
}

#[tokio::test]
async fn sender_reports_connection_failures() {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let cfg = config(
        &test_db,
        &[("METADATA_RELAY_URL", &format!("http://127.0.0.1:{port}"))],
    )
    .await;
    assert!(matches!(
        sender::post(&cfg.current(), &json!({"type": "bug", "message": "Bug"})).await,
        Err(SendError::RequestFailed(_) | SendError::Timeout)
    ));
}

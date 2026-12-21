//! `Mydia.CrashReporter.Sender`: posts a sanitized report to the metadata
//! relay's `POST /crashes/report`.

use std::time::Duration;

use mydia_config::Config;
use mydia_net::{Client, NetError, RawReply, RawRequest};
use serde_json::Value;

use super::{CrashReport, crash_report_url};

/// `@timeout` in Elixir.
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// Why sending a report failed (`Sender.send_report/1`'s error terms).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SendError {
    /// `METADATA_RELAY_URL` is explicitly empty; no request is made.
    #[error("metadata relay not configured")]
    NotConfigured,
    /// HTTP 400 or 413: the relay rejected the body, so retrying cannot help.
    #[error("crash report validation failed")]
    ValidationError(Value),
    /// HTTP 429.
    #[error("crash report rate limited")]
    RateLimited { retry_after: Option<u64> },
    /// HTTP 503.
    #[error("metadata relay service unavailable")]
    ServiceUnavailable,
    /// Any other HTTP status.
    #[error("crash report failed with HTTP {status}")]
    HttpError { status: u16, body: Value },
    #[error("crash report request timed out")]
    Timeout,
    #[error("crash report request failed: {0}")]
    RequestFailed(String),
}

/// Sends `report` to `<relay>/crashes/report`, returning the report id on a
/// 201 (`"unknown"` when the relay named none).
pub async fn send_report(config: &Config, report: &CrashReport) -> Result<String, SendError> {
    let Some(url) = crash_report_url(config) else {
        return Err(SendError::NotConfigured);
    };
    send_http_request(config, &url, report).await
}

async fn send_http_request(
    config: &Config,
    url: &str,
    report: &CrashReport,
) -> Result<String, SendError> {
    let body = serde_json::to_value(report)
        .map_err(|error| SendError::RequestFailed(error.to_string()))?;
    let net = Client::new(config);
    let reply = net
        .raw(RawRequest::post_json(url, body, TIMEOUT))
        .await
        .map_err(|error| match error {
            NetError::Request(ref message) if is_timeout(message) => {
                tracing::warn!("Crash report request timed out");
                SendError::Timeout
            }
            other => {
                tracing::error!(reason = %other, "Crash report request failed");
                SendError::RequestFailed(other.to_string())
            }
        })?;

    match reply.status {
        201 => {
            let id = extract_report_id(&reply);
            tracing::debug!(report_id = %id, "Crash report sent successfully");
            Ok(id)
        }
        400 | 413 => {
            let response = reply_body(&reply);
            tracing::warn!(response = ?response, "Crash report validation failed");
            Err(SendError::ValidationError(response))
        }
        429 => {
            let retry_after = reply
                .header("retry-after")
                .and_then(|value| value.trim().parse::<u64>().ok());
            tracing::warn!(retry_after, "Crash report rate limited");
            Err(SendError::RateLimited { retry_after })
        }
        503 => {
            tracing::warn!("Metadata relay service unavailable");
            Err(SendError::ServiceUnavailable)
        }
        status => {
            let body = reply_body(&reply);
            tracing::error!(status, body = ?body, "Crash report failed with unexpected HTTP status");
            Err(SendError::HttpError { status, body })
        }
    }
}

fn is_timeout(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("timed out") || lower.contains("timeout")
}

/// `extract_report_id/1`: the relay's `id`, or `"unknown"`.
fn extract_report_id(reply: &RawReply) -> String {
    reply
        .json()
        .and_then(|body| body.get("id").cloned())
        .map_or_else(
            || "unknown".to_owned(),
            |id| match id {
                Value::String(text) => text,
                Value::Null => "unknown".to_owned(),
                other => other.to_string(),
            },
        )
}

fn reply_body(reply: &RawReply) -> Value {
    reply.json().unwrap_or_else(|| {
        let text = String::from_utf8_lossy(&reply.body).into_owned();
        if text.is_empty() {
            Value::Null
        } else {
            Value::String(text)
        }
    })
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::panic,
        reason = "tests may unwrap or panic"
    )]
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::http::{HeaderValue, StatusCode, header};
    use axum::routing::post;
    use axum::{Json, response::IntoResponse};
    use mydia_config::{LoadOptions, load};
    use mydia_db::Backend;
    use mydia_db::harness::TestDb;
    use serde_json::{Value, json};

    use super::*;

    async fn config(test_db: &TestDb, env: &[(&str, &str)]) -> Config {
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: env
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect::<HashMap<_, _>>(),
        };
        load(&opts, test_db.db()).await.unwrap()
    }

    async fn relay(
        status: StatusCode,
        response: Value,
        retry_after: Option<&'static str>,
    ) -> (String, Arc<Mutex<Vec<Value>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&seen);
        let router = Router::new().route(
            "/crashes/report",
            post(move |Json(body): Json<Value>| {
                captured.lock().unwrap().push(body);
                let response = response.clone();
                async move {
                    let mut reply = (status, Json(response)).into_response();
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
        (format!("http://127.0.0.1:{port}"), seen)
    }

    fn sample() -> CrashReport {
        CrashReport {
            error_type: "RuntimeError".to_owned(),
            error_message: "boom".to_owned(),
            ..CrashReport::default()
        }
    }

    #[tokio::test]
    async fn an_empty_relay_url_is_not_configured_without_a_request() {
        let test_db = TestDb::migrated(Backend::Sqlite).await;
        let cfg = config(&test_db, &[("METADATA_RELAY_URL", "")]).await;
        assert_eq!(
            send_report(&cfg, &sample()).await,
            Err(SendError::NotConfigured)
        );
    }

    #[tokio::test]
    async fn reports_successful_and_rejected_statuses() {
        let test_db = TestDb::migrated(Backend::Sqlite).await;

        let (url, seen) = relay(StatusCode::CREATED, json!({"id": "report-1"}), None).await;
        let cfg = config(&test_db, &[("METADATA_RELAY_URL", &url)]).await;
        assert_eq!(
            send_report(&cfg, &sample()).await,
            Ok("report-1".to_owned())
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert_eq!(seen.lock().unwrap()[0]["error_type"], "RuntimeError");

        let (url, _) = relay(StatusCode::CREATED, json!({"status": "created"}), None).await;
        let cfg = config(&test_db, &[("METADATA_RELAY_URL", &url)]).await;
        assert_eq!(send_report(&cfg, &sample()).await, Ok("unknown".to_owned()));

        for status in [StatusCode::BAD_REQUEST, StatusCode::PAYLOAD_TOO_LARGE] {
            let (url, _) = relay(status, json!({"error": "rejected"}), None).await;
            let cfg = config(&test_db, &[("METADATA_RELAY_URL", &url)]).await;
            assert_eq!(
                send_report(&cfg, &sample()).await,
                Err(SendError::ValidationError(json!({"error": "rejected"})))
            );
        }

        let (url, _) = relay(
            StatusCode::TOO_MANY_REQUESTS,
            json!({"error": "Too many requests"}),
            Some("60"),
        )
        .await;
        let cfg = config(&test_db, &[("METADATA_RELAY_URL", &url)]).await;
        assert_eq!(
            send_report(&cfg, &sample()).await,
            Err(SendError::RateLimited {
                retry_after: Some(60)
            })
        );

        let (url, _) = relay(StatusCode::SERVICE_UNAVAILABLE, json!({}), None).await;
        let cfg = config(&test_db, &[("METADATA_RELAY_URL", &url)]).await;
        assert_eq!(
            send_report(&cfg, &sample()).await,
            Err(SendError::ServiceUnavailable)
        );

        let (url, _) = relay(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "nope"}),
            None,
        )
        .await;
        let cfg = config(&test_db, &[("METADATA_RELAY_URL", &url)]).await;
        assert_eq!(
            send_report(&cfg, &sample()).await,
            Err(SendError::HttpError {
                status: 500,
                body: json!({"error": "nope"})
            })
        );
    }

    #[tokio::test]
    async fn a_connection_failure_is_a_request_failure() {
        let test_db = TestDb::migrated(Backend::Sqlite).await;
        // Bind then drop the listener so the port has nothing listening.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let cfg = config(
            &test_db,
            &[("METADATA_RELAY_URL", &format!("http://127.0.0.1:{port}"))],
        )
        .await;
        assert!(matches!(
            send_report(&cfg, &sample()).await,
            Err(SendError::RequestFailed(_) | SendError::Timeout)
        ));
    }

    #[tokio::test]
    async fn the_endpoint_is_crashes_report_under_the_relay_url() {
        let test_db = TestDb::migrated(Backend::Sqlite).await;
        let hits = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&hits);
        let router = Router::new().route(
            "/crashes/report",
            post(move || {
                let count = Arc::clone(&count);
                async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::CREATED, Json(json!({"id": "ok"})))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let base = format!("http://127.0.0.1:{port}/");
        let cfg = config(&test_db, &[("METADATA_RELAY_URL", &base)]).await;
        assert_eq!(send_report(&cfg, &sample()).await, Ok("ok".to_owned()));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }
}

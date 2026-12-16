//! `POST /feedback` (`MetadataRelay.Router.handle_feedback/1`): validates a
//! submission, stores it and mails the maintainer in the background.

use std::net::IpAddr;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::HeaderValue;
use axum::http::StatusCode;
use axum::http::header::RETRY_AFTER;
use axum::response::Response;
use serde_json::Value;

use super::notifier::deliver_new_submission;
use super::{FeedbackError, NewSubmission, Submission, TYPES, create_submission};
use crate::AppState;
use crate::ingest_rejection::{self, Caller, Detail, Reason};
use crate::ops::body::BodyParams;
use crate::ops::json_response;
use crate::pairing::json_string;

/// The message cap in bytes.
pub const MAX_MESSAGE_BYTES: usize = 4096;
const LIMIT: u32 = 5;
const WINDOW: Duration = Duration::from_hours(1);

pub async fn post_feedback(State(state): State<AppState>, req: Request) -> Response {
    let (parts, _body) = req.into_parts();
    let caller = Caller::from_parts(&state, &parts);
    let client_ip = caller.client_ip;
    let empty = BodyParams::empty();
    let params = parts
        .extensions
        .get::<BodyParams>()
        .unwrap_or(&empty)
        .0
        .clone();

    let instance_key = rate_limit_instance_id(&params, client_ip);
    let limited = state
        .rate_limiter
        .check(&format!("feedback:ip:{client_ip}"), LIMIT, WINDOW)
        .and_then(|()| {
            state
                .rate_limiter
                .check(&format!("feedback:instance:{instance_key}"), LIMIT, WINDOW)
        });
    if limited.is_err() {
        state.metrics.inc("metadata_relay_rate_limited_total", &[]);
        ingest_rejection::record(&state, &caller, Reason::RateLimited, 429, None);
        let mut resp = json_response(
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":"Too many requests","message":"Rate limit exceeded. Please try again later."}"#,
        );
        resp.headers_mut()
            .insert(RETRY_AFTER, HeaderValue::from_static("3600"));
        return resp;
    }

    let attrs = match validate(&params) {
        Ok(mut attrs) => {
            attrs.source_ip = Some(client_ip.to_string());
            attrs
        }
        Err(Invalid::Fields(errors)) => return validation_failed(&state, &caller, &errors),
        Err(Invalid::MessageTooLong) => {
            ingest_rejection::record(&state, &caller, Reason::MessageTooLong, 400, None);
            return json_response(
                StatusCode::BAD_REQUEST,
                r#"{"error":"Message too long","limit_bytes":4096}"#,
            );
        }
    };

    match create_submission(&state.db, state.clock.now(), &attrs).await {
        Ok(submission) => {
            let body = format!(
                r#"{{"id":{},"status":"created"}}"#,
                json_string(&submission.id)
            );
            schedule_notification(&state, submission);
            json_response(StatusCode::CREATED, body)
        }
        Err(FeedbackError::Invalid(errors)) => validation_failed(&state, &caller, &errors),
        Err(error) => {
            let reason = error.to_string();
            ingest_rejection::record(
                &state,
                &caller,
                Reason::StoreFailed,
                500,
                Some(Detail::Inspected(&reason)),
            );
            json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                r#"{"error":"Internal server error"}"#,
            )
        }
    }
}

fn validation_failed(state: &AppState, caller: &Caller<'_>, errors: &[String]) -> Response {
    let term = Value::Array(errors.iter().cloned().map(Value::String).collect());
    ingest_rejection::record(
        state,
        caller,
        Reason::Validation,
        400,
        Some(Detail::Term(&term)),
    );
    let list: Vec<String> = errors.iter().map(|e| json_string(e)).collect();
    json_response(
        StatusCode::BAD_REQUEST,
        format!(
            r#"{{"error":"Validation failed","errors":[{}]}}"#,
            list.join(",")
        ),
    )
}

/// `Task.Supervisor.start_child`: a failure to mail is logged, never an error
/// for the request.
fn schedule_notification(state: &AppState, submission: Submission) {
    let notifier = state.notifier.clone();
    let config = state.config.feedback.clone();
    tokio::spawn(async move {
        if let Err(error) = deliver_new_submission(&*notifier, config.as_ref(), &submission).await {
            tracing::error!(reason = %error, "Failed to send feedback notification email");
        }
    });
}

/// The bucket for the per-instance limit. A supplied `instance_id` is
/// caller-chosen, so it and the IP fallback live in disjoint namespaces
/// (`supplied:` / `fallback:`): no supplied value can reach another caller's
/// fallback bucket.
fn rate_limit_instance_id(params: &Value, client_ip: IpAddr) -> String {
    match params.get("instance_id").and_then(Value::as_str) {
        Some(value) if !value.is_empty() => format!("supplied:{value}"),
        _ => format!("fallback:{client_ip}"),
    }
}

enum Invalid {
    Fields(Vec<String>),
    MessageTooLong,
}

/// `validate_feedback/1`.
fn validate(params: &Value) -> Result<NewSubmission, Invalid> {
    let get = |key: &str| params.get(key).filter(|v| !v.is_null());
    let r#type = get("type");
    let message = get("message");

    let mut errors = Vec::new();
    for (field, value) in [("type", r#type), ("message", message)] {
        if value
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty())
        {
            errors.push(format!("Missing required field: {field}"));
        }
    }
    match r#type.and_then(Value::as_str) {
        Some(t) if !t.is_empty() && !TYPES.contains(&t) => {
            errors.push(format!("Invalid type: {t}"));
        }
        _ => {}
    }
    for field in ["contact", "instance_id", "mydia_version"] {
        if get(field).is_some_and(|v| !v.is_string()) {
            errors.push(format!("Invalid field: {field}"));
        }
    }
    if !errors.is_empty() {
        return Err(Invalid::Fields(errors));
    }

    let text = |key: &str| get(key).and_then(Value::as_str);
    let message = text("message").unwrap_or_default();
    if message.len() > MAX_MESSAGE_BYTES {
        return Err(Invalid::MessageTooLong);
    }
    let normalized = |key: &str| {
        text(key)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    Ok(NewSubmission {
        r#type: text("type").unwrap_or_default().to_owned(),
        message: message.to_owned(),
        contact: normalized("contact"),
        instance_id: normalized("instance_id"),
        mydia_version: normalized("mydia_version"),
        source_ip: None,
    })
}

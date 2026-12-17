//! `POST /update-check` (`MetadataRelay.UpdateCheck.Handler`): a Mydia
//! install asks whether a newer release exists.
//!
//! There is no rate limit: behind Cloudflare every caller resolves to a
//! shared edge address.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::Value;

use super::{RecordError, record};
use crate::AppState;
use crate::ops::body::BodyParams;
use crate::ops::json_response;
use crate::pairing::json_string;

pub async fn post_update_check(State(state): State<AppState>, params: BodyParams) -> Response {
    let params = params.0;
    let version = match record(&state.db, &params, state.clock.now()).await {
        Ok(record) => {
            state.metrics.inc("metadata_relay_update_checks_total", &[]);
            Some(record.version)
        }
        Err(RecordError::Invalid(fields)) => {
            let fields: Vec<String> = fields.iter().map(|f| json_string(f)).collect();
            return json_response(
                StatusCode::BAD_REQUEST,
                format!(
                    r#"{{"error":"Validation failed","fields":[{}]}}"#,
                    fields.join(",")
                ),
            );
        }
        // Storage trouble is ours, not the install's: a check that validated
        // is still answered.
        Err(RecordError::Db(error)) => {
            tracing::error!("[UpdateCheck] Failed to record a check: {error}");
            params
                .get("version")
                .and_then(Value::as_str)
                .map(str::to_owned)
        }
    };
    let body = match state.releases.latest_for(version.as_deref()) {
        None => r#"{"latest_version":null,"release_url":null}"#.to_owned(),
        Some(release) => format!(
            r#"{{"latest_version":{},"release_url":{}}}"#,
            json_string(&release.version),
            crate::jason::encode(&release.url),
        ),
    };
    json_response(StatusCode::OK, body)
}

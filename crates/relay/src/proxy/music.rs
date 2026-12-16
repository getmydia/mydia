//! `GET /music/**`: `Music.Handler`, `Music.Client` and
//! `Router.handle_music_request` / `handle_image_request`.
//!
//! `MusicBrainz` routes ask `<path>?fmt=json&...` (the `inc` lists are fixed by
//! the handler; `+` is written `%2B`, as `URI.encode_query` does). `search`
//! needs `query` and `type` (400 otherwise) and asks `/<type>?fmt=json&query=`.
//! `cover/:id` asks the Cover Art Archive for `front-500`, then `front` on a
//! 404, and sends the image as `image/jpeg; charset=utf-8`.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::Response;
use axum::routing::get;
use serde_json::Value;

use super::tmdb::transport_reason;
use super::tmdb::{decoded_body, internal_server_error, is_json, param_text, segment};
use super::{encode_query, relay_json};
use crate::AppState;
use crate::ops::body::parse_urlencoded;
use crate::ops::{bare_response, json_response};
use crate::upstream::UpstreamReply;

/// Route, then the path before the id and the `inc` list (for `MusicBrainz`).
const BY_ID: &[(&str, &str, &str)] = &[
    (
        "/music/artist/{id}",
        "/artist/",
        "url-rels+genres+release-groups",
    ),
    (
        "/music/release/{id}",
        "/release/",
        "recordings+artist-credits+labels+release-groups+genres",
    ),
    (
        "/music/release-group/{id}",
        "/release-group/",
        "releases+artist-credits+genres",
    ),
    (
        "/music/recording/{id}",
        "/recording/",
        "releases+artist-credits+genres",
    ),
];

pub fn routes() -> Router<AppState> {
    let mut router = Router::new().route("/music/search", get(search));
    for &(route, before, inc) in BY_ID {
        router = router.route(
            route,
            get(
                move |State(state): State<AppState>, Path(id): Path<String>| async move {
                    let target = format!(
                        "{before}{}?{}",
                        segment(&id),
                        encode_query(&[("fmt", "json"), ("inc", inc)])
                    );
                    relay_json(&state, "musicbrainz", &state.upstreams.musicbrainz, &target).await
                },
            ),
        );
    }
    router.route("/music/cover/{id}", get(cover))
}

async fn search(State(state): State<AppState>, uri: Uri) -> Response {
    let params = match uri.query() {
        Some(q) if !q.is_empty() => match parse_urlencoded(q) {
            Ok(p) => p,
            Err(_) => return internal_server_error(),
        },
        _ => Value::Object(serde_json::Map::new()),
    };
    let (Some(query), Some(kind)) = (params.get("query"), params.get("type")) else {
        state.metrics.inc(
            "metadata_relay_requests_total",
            &[("service", "musicbrainz"), ("status", "error")],
        );
        return json_response(
            StatusCode::BAD_REQUEST,
            r#"{"error":"Missing required parameters: query, type"}"#,
        );
    };
    // A value Elixir cannot interpolate (a map) raises.
    let (Some(query), Some(kind)) = (param_text(query), param_text(kind)) else {
        return internal_server_error();
    };
    let target = format!(
        "/{}?{}",
        segment(&kind),
        encode_query(&[("fmt", "json"), ("query", &query)])
    );
    relay_json(&state, "musicbrainz", &state.upstreams.musicbrainz, &target).await
}

/// What `Client.get_caa/1` returns.
enum Caa {
    Image(Vec<u8>),
    NotFound,
    /// `{:error, {:http_error, status}}`.
    Status(u16),
    /// `{:error, reason}`: the `inspect/1` text, or a raise (`None`).
    Failed(Option<String>),
}

async fn get_caa(state: &AppState, path: &str) -> Caa {
    let reply: UpstreamReply = match state
        .upstreams
        .coverart
        .get(path, &[], HeaderMap::new())
        .await
    {
        Ok(reply) => reply,
        Err(e) => return Caa::Failed(Some(transport_reason(&e))),
    };
    match reply.status {
        200..=299 => {
            // Req decodes a JSON body into a term, which `send_resp` rejects.
            if is_json(&reply) && !reply.body.is_empty() {
                return match decoded_body(&reply) {
                    Ok(_) => Caa::Failed(None),
                    Err(reason) => Caa::Failed(Some(reason)),
                };
            }
            Caa::Image(reply.body.to_vec())
        }
        404 => Caa::NotFound,
        status => Caa::Status(status),
    }
}

async fn cover(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let base = format!("/release/{}", segment(&id));
    let mut result = get_caa(&state, &format!("{base}/front-500")).await;
    if matches!(result, Caa::NotFound) {
        result = get_caa(&state, &format!("{base}/front")).await;
    }
    match result {
        Caa::Image(body) => {
            let mut resp = bare_response(StatusCode::OK, body);
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static("image/jpeg; charset=utf-8"),
            );
            resp
        }
        Caa::NotFound => bare_response(StatusCode::NOT_FOUND, "Not found"),
        Caa::Status(status) => match StatusCode::from_u16(status) {
            Ok(code) => bare_response(code, "Upstream error"),
            Err(_) => internal_server_error(),
        },
        Caa::Failed(Some(reason)) if !reason.is_empty() => {
            bare_response(StatusCode::INTERNAL_SERVER_ERROR, reason)
        }
        Caa::Failed(_) => internal_server_error(),
    }
}

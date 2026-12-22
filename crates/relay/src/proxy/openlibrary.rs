//! `GET /openlibrary/**`: `OpenLibrary.Handler`, `OpenLibrary.Client` and
//! `Router.handle_openlibrary_request`.
//!
//! `isbn/:isbn` asks `/api/books` for `ISBN:<isbn>`; `search` forwards every
//! caller parameter to `/search.json` (Req writes the `?` even when there are
//! none); `works/:id` and `authors/:id` ask `/<kind>/<id>.json` with no query.
//! The answer is Open Library's status (2xx as 200) and body, relayed as bytes
//! (see `tmdb.rs` for the deviation).

use axum::Router;
use axum::extract::{Path, State};
use axum::http::Uri;
use axum::response::Response;
use axum::routing::get;

use super::tmdb::{caller_params, internal_server_error, segment};
use super::{encode_query, relay_json};
use crate::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/openlibrary/isbn/{isbn}", get(isbn))
        .route("/openlibrary/search", get(search))
        .route(
            "/openlibrary/works/{id}",
            get(|s, p| by_olid(s, p, "works")),
        )
        .route(
            "/openlibrary/authors/{id}",
            get(|s, p| by_olid(s, p, "authors")),
        )
}

async fn isbn(State(state): State<AppState>, Path(isbn): Path<String>) -> Response {
    let query = encode_query(&[
        ("bibkeys", &format!("ISBN:{isbn}")),
        ("jscmd", "data"),
        ("format", "json"),
    ]);
    let target = format!("/api/books?{query}");
    relay_json(&state, "openlibrary", &state.upstreams.openlibrary, &target).await
}

async fn search(State(state): State<AppState>, uri: Uri) -> Response {
    let Some(query) = caller_params(&uri, false) else {
        return internal_server_error();
    };
    let target = format!("/search.json?{query}");
    relay_json(&state, "openlibrary", &state.upstreams.openlibrary, &target).await
}

async fn by_olid(State(state): State<AppState>, Path(olid): Path<String>, kind: &str) -> Response {
    let target = format!("/{kind}/{}.json", segment(&olid));
    relay_json(&state, "openlibrary", &state.upstreams.openlibrary, &target).await
}

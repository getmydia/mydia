//! `GET /api/v1/events`: the in-process event bus as Server-Sent Events.

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::{HeaderName, HeaderValue};
use axum::response::IntoResponse;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use mydia_core::auth::Principal;
use mydia_events::{Audience, Envelope};
use serde::Deserialize;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::{Stream, StreamExt};

use crate::AppState;
use crate::auth::CurrentUser;

const KEEP_ALIVE: Duration = Duration::from_secs(15);

/// Tells nginx, which buffers proxied responses by default, to pass a streamed
/// one on as it is written. Without it the browser gets events late or never.
pub const UNBUFFERED: (HeaderName, HeaderValue) = (
    HeaderName::from_static("x-accel-buffering"),
    HeaderValue::from_static("no"),
);

#[derive(Deserialize)]
pub(crate) struct EventsQuery {
    /// Comma-separated topic names; absent means every topic.
    topics: Option<String>,
}

/// Whether the audience admits the principal.
fn admits(audience: Audience, principal: &Principal) -> bool {
    match audience {
        Audience::Everyone => true,
        Audience::MinRole(role) => principal.at_least(role),
        Audience::UserOrMinRole(user, role) => {
            principal.user_id == user || principal.at_least(role)
        }
        Audience::Nobody => false,
    }
}

fn to_sse(envelope: &Envelope) -> Option<SseEvent> {
    match SseEvent::default()
        .event(envelope.topic)
        .json_data(envelope)
    {
        Ok(event) => Some(event),
        Err(error) => {
            tracing::error!(topic = envelope.topic, %error, "SSE envelope is not serializable");
            None
        }
    }
}

fn event_stream(
    state: &AppState,
    principal: Principal,
    topics: Option<Vec<String>>,
) -> impl Stream<Item = Result<SseEvent, Infallible>> + use<> {
    BroadcastStream::new(state.events.subscribe_all()).filter_map(move |item| match item {
        Ok(envelope) => {
            let wanted = topics
                .as_ref()
                .is_none_or(|t| t.iter().any(|t| t == envelope.topic));
            if wanted && admits(envelope.audience, &principal) {
                to_sse(&envelope).map(Ok)
            } else {
                None
            }
        }
        // The client missed events; it refetches everything on `resync`.
        Err(BroadcastStreamRecvError::Lagged(_)) => {
            Some(Ok(SseEvent::default().event("resync").data("{}")))
        }
    })
}

/// Live events from the in-process bus, filtered by topic and audience.
#[utoipa::path(
    get,
    path = "/api/v1/events",
    operation_id = "http_events",
    tag = "kernel",
    params(("topics" = Option<String>, Query, description = "Comma-separated topics; all when absent")),
    responses(
        (status = 200, description = "Server-Sent Events stream", content_type = "text/event-stream", body = String),
        (status = 401, description = "Not authenticated")
    )
)]
pub(crate) async fn events(
    State(state): State<AppState>,
    CurrentUser(principal): CurrentUser,
    Query(query): Query<EventsQuery>,
) -> impl IntoResponse {
    let topics = query.topics.map(|raw| {
        raw.split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    });
    (
        [UNBUFFERED],
        Sse::new(event_stream(&state, principal, topics))
            .keep_alive(KeepAlive::new().interval(KEEP_ALIVE)),
    )
}

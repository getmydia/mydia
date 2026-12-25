//! `mydia_http_request_duration_milliseconds` for `GET /metrics`
//! (`Mydia.Metrics.Definitions.http/0`): request durations by route pattern,
//! method and status class.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::{MatchedPath, Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use mydia_core::metrics::Histogram;

/// Histogram upper bounds in milliseconds (`Mydia.Metrics.Buckets.Http`).
const BUCKETS_MS: [u64; 10] = [5, 10, 25, 50, 100, 250, 500, 1_000, 5_000, 30_000];

/// A histogram with ten finite buckets: 5, 10, 25, 50, 100, 250, 500 ms and
/// 1, 5 and 30 s.
pub type HttpHistogram = Histogram<{ BUCKETS_MS.len() }>;

/// Scrapes and health checks are not counted (`Tags.keep_http?/1`).
const UNSCRAPED_ROUTES: [&str; 2] = ["/metrics", "/health"];

/// The labels of one series, each from a bounded set: a route pattern (never
/// the requested path), a standard HTTP method and a status class.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct HttpLabels {
    pub method: &'static str,
    /// The pattern in Phoenix's spelling (`/api/v1/stream/file/:id`).
    pub route: String,
    pub status_class: &'static str,
}

/// The request durations recorded in this process. The server registers one
/// in `Services` when metrics are on and layers [`track`] over its routes.
#[derive(Debug, Default)]
pub struct HttpMetrics {
    series: Mutex<BTreeMap<HttpLabels, HttpHistogram>>,
}

impl HttpMetrics {
    fn record(&self, labels: HttpLabels, duration: Duration) {
        self.series
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(labels)
            .or_default()
            .record(&BUCKETS_MS, duration);
    }

    /// A copy of every series, ordered by labels.
    pub fn snapshot(&self) -> Vec<(HttpLabels, HttpHistogram)> {
        self.series
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(labels, histogram)| (labels.clone(), histogram.clone()))
            .collect()
    }
}

/// Middleware that records how long a matched route took to start its
/// response. A request no route matches is not recorded, as in Elixir, where
/// the router never dispatches it; that includes the SPA's pages and assets,
/// which the fallback serves.
pub async fn track(
    State(metrics): State<Arc<HttpMetrics>>,
    matched: Option<MatchedPath>,
    request: Request,
    next: Next,
) -> Response {
    let method = method_label(request.method());
    let route = matched.and_then(|path| route_label(path.as_str()));
    let started = Instant::now();
    let response = next.run(request).await;
    if let (Some(method), Some(route)) = (method, route) {
        let labels = HttpLabels {
            method,
            route,
            status_class: status_class(response.status()),
        };
        metrics.record(labels, started.elapsed());
    }
    response
}

/// `None` for `OPTIONS`: Elixir's CORS plug answers it before the router.
/// `HEAD` counts as `GET` (`Plug.Head`). A method outside the standard ones
/// is client-chosen text, so it must not become a label.
fn method_label(method: &Method) -> Option<&'static str> {
    match *method {
        Method::OPTIONS => None,
        Method::GET | Method::HEAD => Some("GET"),
        Method::POST => Some("POST"),
        Method::PUT => Some("PUT"),
        Method::PATCH => Some("PATCH"),
        Method::DELETE => Some("DELETE"),
        _ => Some("unknown"),
    }
}

/// Phoenix's spelling of an axum route pattern (`{id}` is `:id`, `{*path}`
/// is `*path`), so the label keeps its value across the port. `None` for a
/// route that is not counted: axum's own pattern for a fallback, a scrape or
/// a health check.
fn route_label(pattern: &str) -> Option<String> {
    if pattern.contains("{*__private__axum") || UNSCRAPED_ROUTES.contains(&pattern) {
        return None;
    }
    Some(
        pattern
            .replace("{*", "*")
            .replace('{', ":")
            .replace('}', ""),
    )
}

fn status_class(status: StatusCode) -> &'static str {
    match status.as_u16() / 100 {
        1 => "1xx",
        2 => "2xx",
        3 => "3xx",
        4 => "4xx",
        5 => "5xx",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_come_from_bounded_sets() {
        assert_eq!(
            route_label("/api/v1/stream/{kind}/{id}").as_deref(),
            Some("/api/v1/stream/:kind/:id")
        );
        assert_eq!(
            route_label("/player/{*path}").as_deref(),
            Some("/player/*path")
        );
        assert_eq!(route_label("/metrics"), None);
        assert_eq!(route_label("/health"), None);
        assert_eq!(route_label("/{*__private__axum_fallback}"), None);
        assert_eq!(method_label(&Method::HEAD), Some("GET"));
        assert_eq!(method_label(&Method::OPTIONS), None);
        assert_eq!(
            Method::from_bytes(b"XYZZY")
                .ok()
                .and_then(|m| method_label(&m)),
            Some("unknown")
        );
        assert_eq!(status_class(StatusCode::NOT_FOUND), "4xx");
    }
}

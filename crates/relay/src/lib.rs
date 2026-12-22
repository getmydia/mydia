//! The mydia metadata relay: a Rust port of the Elixir `metadata-relay`.

pub mod backup;
pub mod boot;
pub mod cache;
pub mod client_config;
pub mod config;
pub mod crashes;
pub mod dashboard;
pub mod db;
pub mod feedback;
pub mod ingest_rejection;
pub mod inspect;
pub mod jason;
pub mod jobs;
pub mod ops;
pub mod pairing;
pub mod player_logs;
pub mod proxy;
pub mod state;
pub mod subtitles;
pub mod update_check;
pub mod upstream;

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::Request;
use axum::middleware::{from_fn, from_fn_with_state};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tower::ServiceExt as _;

pub use state::AppState;

use crate::jobs::Jobs;
use crate::ops::{middleware, routes};

/// The relay's app: `MetadataRelayWeb.Endpoint` around
/// `MetadataRelayWeb.Router` (dashboards, then everything else forwarded to
/// `MetadataRelay.Router`).
pub fn build_app(state: AppState) -> Router {
    build_app_with_api_routes(state, api_routes())
}

/// `MetadataRelay.Router`'s routes: ops, then each area's.
pub fn api_routes() -> Router<AppState> {
    Router::new()
        .merge(routes::routes())
        .merge(proxy::router())
        .merge(subtitles::routes())
        .merge(pairing::routes())
        .merge(player_logs::routes())
        .merge(backup::routes())
        .merge(feedback::routes())
        .merge(crashes::routes())
        .merge(update_check::routes())
    // Area routes (Tasks 13-21): `.merge(<area>::routes())`.
}

/// [`build_app`] with `routes` in place of [`api_routes`], behind the same
/// layers: tests mount their own handlers here to exercise the API router's
/// middleware (the response cache, the proxy rate limit).
#[doc(hidden)]
pub fn build_app_with_api_routes(state: AppState, routes: Router<AppState>) -> Router {
    // MetadataRelay.Router: its Plug.Parsers, then the response cache and the
    // proxy rate limit (spec 5.2 item 7: a hit never reaches the limiter),
    // then the routes and the catch-all 404. Axum runs the last `.layer`
    // first.
    let api: Router = Router::new()
        .merge(routes)
        .fallback(routes::not_found)
        .method_not_allowed_fallback(routes::not_found)
        .layer(from_fn_with_state(state.clone(), proxy::proxy_rate_limit))
        .layer(from_fn_with_state(state.clone(), cache::layer::cache))
        .layer(from_fn(middleware::router_parsers))
        .with_state(state.clone());

    // MetadataRelayWeb.Router: the dashboards match first; any other request,
    // including a dashboard path with a method no dashboard route takes, is
    // forwarded to the API router (`forward "/"`), never a 405.
    let forward = {
        let api = api.clone();
        move |req: Request| {
            let api = api.clone();
            async move {
                match api.oneshot(req).await {
                    Ok(resp) => resp,
                    Err(never) => match never {},
                }
            }
        }
    };
    let web: Router = Router::new()
        .merge(dashboard::routes(&state))
        .method_not_allowed_fallback(forward)
        .fallback_service(api)
        .with_state(state.clone());

    // MetadataRelayWeb.Endpoint, with Plug.Static (`dashboard::assets`) first.
    middleware::endpoint(state, web)
}

/// Registers the periodic jobs (`main` runs them; each area adds its own).
pub fn register_jobs(state: &AppState, jobs: &mut Jobs) {
    // Cache.InMemory's periodic sweep of expired entries.
    let cache = Arc::clone(&state.cache);
    jobs.spawn_periodic(
        "cache_cleanup",
        cache::in_memory::CLEANUP_INTERVAL,
        move || {
            let cache = Arc::clone(&cache);
            Box::pin(async move { cache.cleanup_expired() })
        },
    );
    proxy::tvdb::register_jobs(state, jobs);
    player_logs::sweeper::register_jobs(state, jobs);
    backup::sweeper::register_jobs(state, jobs);
    update_check::register_jobs(state, jobs);
    // Area jobs (Tasks 18, 21): `<area>::register_jobs(state, jobs)`.
}

/// How long in-flight requests may run after SIGTERM: below Kubernetes'
/// default 30 s grace period (the Deployment sets none), so the jobs still
/// shut down before SIGKILL.
pub const SHUTDOWN_DRAIN: Duration = Duration::from_secs(20);

/// Serves `app` on `listener` behind Bandit's request checks
/// ([`ops::bandit`]) until `shutdown` resolves, then stops accepting
/// connections and lets in-flight requests finish for at most `drain`.
pub async fn serve(
    listener: TcpListener,
    app: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
    drain: Duration,
) -> std::io::Result<()> {
    serve_with_body_timeout(
        listener,
        app,
        shutdown,
        drain,
        ops::bandit::BODY_READ_TIMEOUT,
    )
    .await
}

/// [`serve`] with another per-read body timeout (tests).
#[doc(hidden)]
pub async fn serve_with_body_timeout(
    listener: TcpListener,
    app: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
    drain: Duration,
    body_read_timeout: Duration,
) -> std::io::Result<()> {
    let signalled = Arc::new(Notify::new());
    let notify = Arc::clone(&signalled);
    // Bandit's refusals come before anything the endpoint does.
    let app = app.layer(from_fn_with_state(
        ops::bandit::BodyReadTimeout(body_read_timeout),
        ops::bandit::request_checks,
    ));
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown.await;
        notify.notify_one();
    });
    tokio::select! {
        result = server.into_future() => result,
        () = async {
            signalled.notified().await;
            tokio::time::sleep(drain).await;
        } => {
            tracing::warn!("in-flight requests still running after {}s, stopping", drain.as_secs());
            Ok(())
        }
    }
}

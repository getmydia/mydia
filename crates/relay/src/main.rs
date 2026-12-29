//! `mydia-relay`: boots as `MetadataRelay.Application.start/2` does, then
//! serves on `0.0.0.0:$PORT` until SIGTERM or SIGINT.

#![allow(
    clippy::print_stderr,
    reason = "the binary reports a bad configuration on stderr"
)]

use std::io::IsTerminal;
use std::sync::Arc;

use mydia_core::clock::SystemClock;
use mydia_relay::boot;
use mydia_relay::cache::{Cache, RedisHandle};
use mydia_relay::client_config;
use mydia_relay::config::Config;
use mydia_relay::dashboard::auth::Gate;
use mydia_relay::feedback::notifier::{Notifier, NullNotifier, SmtpNotifier};
use mydia_relay::jobs::Jobs;
use mydia_relay::ops::metrics::Metrics;
use mydia_relay::ops::rate_limit::RateLimiter;
use mydia_relay::pairing::Pairing;
use mydia_relay::player_logs::ReportBudget;
use mydia_relay::proxy::tvdb_auth::TvdbAuth;
use mydia_relay::update_check::releases::Releases;
use mydia_relay::upstream::Upstreams;
use mydia_relay::{AppState, SHUTDOWN_DRAIN, build_app, db, register_jobs, serve};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_ansi(std::io::stdout().is_terminal())
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = match Config::from_env(|name| std::env::var(name).ok()) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    };

    for line in boot::upstream_override_warnings(config.env, |name| std::env::var(name).ok()) {
        tracing::warn!("{line}");
    }
    let redis = connect_cache(&config);
    let (level, line) = boot::subtitle_support_line(&config);
    boot::log(level, line);
    let (level, line) = client_config::log_line(&config);
    boot::log(level, &line);
    let (level, line) = boot::tvdb_line(&config);
    boot::log(level, line);
    let (level, line) = boot::dashboard_auth_line(&config);
    boot::log(level, line);

    let db = match db::open(&config).await {
        Ok(db) => db,
        Err(error) => {
            eprintln!("database: {error}");
            std::process::exit(1);
        }
    };

    let port = config.port;
    let upstreams = Upstreams::new(&config.upstream);
    let clock: Arc<SystemClock> = Arc::new(SystemClock);
    let tvdb_auth = Arc::new(TvdbAuth::new(
        config.tvdb_api_key.clone(),
        upstreams.tvdb.clone(),
        clock.clone(),
    ));
    let report_budget = Arc::new(ReportBudget::new(config.player_logs_report_budget_bytes));
    let notifier: Arc<dyn Notifier> = match config.feedback.as_ref().and_then(|f| f.smtp.clone()) {
        Some(smtp) => Arc::new(SmtpNotifier::new(smtp)),
        None => Arc::new(NullNotifier),
    };
    let dashboard_gate = Arc::new(Gate::new(&config.dashboard_auth));
    let state = AppState {
        config: Arc::new(config),
        db,
        cache: Arc::new(Cache::new(redis.clone())),
        pairing: Arc::new(Pairing::new(redis.clone(), clock.clone())),
        redis,
        clock,
        upstreams: Arc::new(upstreams),
        metrics: Arc::new(Metrics::new()),
        rate_limiter: Arc::new(RateLimiter::new()),
        tvdb_auth,
        report_budget,
        notifier,
        releases: Arc::new(Releases::new()),
        dashboard_gate,
    };

    // `TVDB.Auth` logs in as it starts; a failure stops the application.
    if boot::tvdb_enabled(&state.config)
        && let Err(error) = state.tvdb_auth.start().await
    {
        eprintln!("TVDB authentication failed: {}", error.inspect());
        std::process::exit(1);
    }

    let mut jobs = Jobs::new();
    register_jobs(&state, &mut jobs);

    let listener = match tokio::net::TcpListener::bind(("0.0.0.0", port)).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("cannot listen on port {port}: {error}");
            std::process::exit(1);
        }
    };
    tracing::info!("Running MetadataRelayWeb.Endpoint on 0.0.0.0:{port}");
    if let Err(error) = serve(
        listener,
        build_app(state),
        shutdown_signal(),
        SHUTDOWN_DRAIN,
    )
    .await
    {
        tracing::error!("server error: {error}");
    }
    jobs.shutdown().await;
}

/// `Application.configure_cache/0`: Redis when `REDIS_URL` is set and
/// parses, else memory. A Redis that is down is not an error here: the cache
/// falls back to memory per call.
fn connect_cache(config: &Config) -> Option<RedisHandle> {
    let Some(url) = &config.redis_url else {
        tracing::info!("REDIS_URL not set, using in-memory cache");
        return None;
    };
    tracing::info!("REDIS_URL detected, attempting to connect to Redis");
    let handle = RedisHandle::from_url(url).ok();
    if handle.is_none() {
        tracing::warn!(
            "Failed to parse REDIS_URL: :invalid_redis_url, falling back to in-memory cache"
        );
    }
    handle
}

/// SIGTERM or SIGINT.
async fn shutdown_signal() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        () = ctrl_c => {},
        () = term => {},
    }
    tracing::info!("shutting down");
}

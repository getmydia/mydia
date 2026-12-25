//! The `mydia` server: boot sequence, router assembly, embedded SPA.

mod admin_channel;
pub mod cli;
mod database;
pub mod error_tracker;
mod features;
pub mod graphql;
pub mod logging;
pub mod service;
pub mod shell;
pub mod spa;

use std::collections::HashMap;
use std::future::{Future, IntoFuture as _};
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::http::{HeaderName, Method, header};
use axum::routing::get;
use axum::serve::{Listener, ListenerExt as _};
use mydia_config::{
    ConfigError, ConfigHandle, ConfigValidator, LoadOptions, ServerConfig, SettingsRegistry,
    load_bootstrap, load_with_validators,
};
use mydia_core::clock::{Clock, SystemClock};
use mydia_db::{Backend, DbError, MigrateOutcome, Migration, connect};
use mydia_events::EventBus;
use mydia_graphql::GraphqlHandle;
use mydia_http::metrics::HttpMetrics;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx, api_router};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::cors::{Any, CorsLayer};

pub use features::features;

/// Capacity of each event-bus channel.
const EVENT_BUS_CAPACITY: usize = 1024;

/// How long shutdown waits for running jobs (Oban's `shutdown_grace_period`).
pub const JOBS_SHUTDOWN_GRACE: Duration = Duration::from_secs(15);

/// How long shutdown waits for open HTTP connections. Every open browser tab
/// holds an event stream that never ends by itself, and Docker kills a
/// container 10 seconds after asking it to stop.
pub const HTTP_SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// Shortest accepted `server.guardian_secret_key`, after trimming.
const MIN_SECRET_LEN: usize = 32;

/// Why the server could not start.
#[derive(Debug, thiserror::Error)]
pub enum BootError {
    #[error("configuration: {0}")]
    Config(#[from] ConfigError),
    #[error("{0}")]
    Database(#[from] DbError),
    #[error("{0}")]
    ElixirUpgrade(#[from] mydia_elixir_upgrade::UpgradeError),
    #[error("feature `{feature}`: {message}")]
    Feature {
        feature: &'static str,
        message: String,
    },
    #[error("cannot listen on {addr}: {source}")]
    Bind { addr: String, source: io::Error },
    #[error("cannot create data root {}: {source}", path.display())]
    DataRoot { path: PathBuf, source: io::Error },
    #[error("invalid listening address: {0}")]
    BindIp(String),
    #[error("HTTPS certificate: {0}")]
    Certificate(String),
    #[error("HTTPS listener: {0}")]
    Tls(String),
}

/// A running server.
#[derive(Debug)]
pub struct BoundServer {
    /// The HTTP address actually bound (useful with port `0`).
    pub addr: SocketAddr,
    /// The HTTPS address actually bound, when the player is on.
    pub https_addr: Option<SocketAddr>,
    /// Completes when the server has shut down.
    pub handle: JoinHandle<io::Result<()>>,
    /// The services the features provided (for the wiring test).
    pub services: mydia_http::services::Services,
}

/// The full application: the API router (with every feature's legacy
/// routes), the player GraphQL routes ([`graphql::schema`]), then every
/// feature's browser routes, then the SPA as fallback for every other path
/// outside `/api`, all behind the player switch.
pub fn app(state: AppState, features: &[Arc<dyn Feature>]) -> Router {
    app_with_graphql(state, features, graphql::schema())
}

/// [`app`] with `schema` served at `/api/graphql` (tests mount their own
/// root objects).
pub fn app_with_graphql<Q, M>(
    state: AppState,
    features: &[Arc<dyn Feature>],
    schema: async_graphql::Schema<Q, M, async_graphql::EmptySubscription>,
) -> Router
where
    Q: async_graphql::ObjectType + 'static,
    M: async_graphql::ObjectType + 'static,
{
    let graphql = graphql::routes(state.clone(), schema);
    let tracker_state = state.clone();
    let http_metrics = state.services.get::<HttpMetrics>();
    // Elixir's CORS plug skips plugin page paths: the page controller answers
    // their preflight itself (`MydiaWeb.Plugs.UnlessPluginPage`).
    let (browser, plugin_pages) =
        features
            .iter()
            .fold((Router::new(), Router::new()), |(browser, plugin), f| {
                if f.name() == "plugins" {
                    (browser, plugin.merge(f.browser_routes()))
                } else {
                    (browser.merge(f.browser_routes()), plugin)
                }
            });
    let browser = browser.with_state(state.clone());
    let plugin_pages = plugin_pages.with_state(state.clone());
    let cors_router = api_router(state, features)
        .merge(graphql)
        .merge(browser)
        // The sign-in pages are SPA routes that the browser routes' wildcard
        // (`/auth/{provider}`) or their own POST-only route would otherwise
        // answer (404 / 405).
        .route("/auth/login", get(spa::serve))
        .route("/auth/login/totp", get(spa::serve))
        .route("/service-worker.js", get(spa::retired_service_worker))
        .fallback(spa::serve)
        // Elixir's `Corsica` plug (`endpoint.ex`): any origin, these methods
        // and headers, no credentials (Corsica's default). It sits before the
        // router so OPTIONS preflights answer without authentication.
        .layer(cors_layer());
    let router = cors_router
        .merge(plugin_pages)
        // Unhandled internal errors feed the system ErrorTracker; expected 4xx
        // answers and deliberate 503s stay out of it (`MydiaWeb.ErrorTrackerFilter`).
        .layer(CatchPanicLayer::custom(error_tracker::panic_response))
        .layer(axum::middleware::from_fn_with_state(
            tracker_state,
            error_tracker::track,
        ))
        // ENABLE_PLAYER=false answers 404 for every player path, whichever
        // slice serves it (`mydia_streaming::player_switch`).
        .layer(mydia_streaming::player_switch::layer());
    // Outermost, so it times the whole answer and counts caught panics.
    match http_metrics {
        Some(metrics) => router.layer(axum::middleware::from_fn_with_state(
            metrics,
            mydia_http::metrics::track,
        )),
        None => router,
    }
}

/// The CORS policy of `MydiaWeb.Endpoint`: origins `*`, allow headers
/// `content-type`, `authorization` and `x-request-id`, methods GET/HEAD/POST/
/// PUT/DELETE/OPTIONS, no credentials.
pub fn cors_layer() -> CorsLayer {
    CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([
            Method::GET,
            Method::HEAD,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::CONTENT_TYPE,
            header::AUTHORIZATION,
            HeaderName::from_static("x-request-id"),
        ])
}

/// Every setting definition: the kernel's (`mydia_http::kernel_settings`,
/// then the jobs kernel's `oban.*`), then each feature's, in registration
/// order.
pub fn settings_registry(features: &[Arc<dyn Feature>]) -> Result<SettingsRegistry, ConfigError> {
    SettingsRegistry::new(
        mydia_http::kernel_settings()
            .into_iter()
            .chain(mydia_jobs::settings())
            .chain(mydia_net::proxy_settings())
            .chain(features.iter().flat_map(|f| f.settings()))
            .collect(),
    )
}

/// Boots the server with every slice. See [`run_with`].
pub async fn run(
    opts: LoadOptions,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<BoundServer, BootError> {
    run_with(opts, features(), shutdown).await
}

/// Boots the server with `features`: bootstrap config (refusing a missing or
/// short secret), database and migrations, full config, settings
/// registry, each feature's `provide`, state, each feature's `start` and
/// `after_start`, the job engine (every feature's `workers` and `cron`; boot
/// reset, then the queues), router, bind. Serves until `shutdown` resolves,
/// then stops the job engine ([`JOBS_SHUTDOWN_GRACE`]) and runs each
/// feature's `stop` (in reverse order) before the handle completes.
#[expect(
    clippy::too_many_lines,
    reason = "the boot sequence in order, as Application.start"
)]
pub async fn run_with(
    opts: LoadOptions,
    features: Vec<Arc<dyn Feature>>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<BoundServer, BootError> {
    let bootstrap = load_bootstrap(&opts)?;
    let config_file = opts.config_file.display();
    if opts.config_file.exists() {
        tracing::info!(%config_file, "read the config file");
    } else {
        tracing::info!(%config_file, "no config file; using the environment and saved settings");
    }
    log_deprecated_env(&opts.env);
    check_secrets(&bootstrap.server, &opts.env)?;
    let ip = mydia_config::listen_ip(&opts.env).map_err(BootError::BindIp)?;
    let https_port = https_port(&opts.env)?;
    let player_enabled = match mydia_streaming::player_switch::parse(
        opts.env.get("ENABLE_PLAYER").map(String::as_str),
    ) {
        Ok(on) => on,
        Err(message) => {
            tracing::error!("{message}; the player is off");
            false
        }
    };

    let data_root = mydia_config::data_root(&opts.env);
    mydia_config::ensure_data_root(&data_root).map_err(|source| BootError::DataRoot {
        path: data_root.clone(),
        source,
    })?;
    mydia_config::set_boot_data_root(&data_root);
    let db = connect(&bootstrap.db).await?;
    let migrations: Vec<Migration> = features.iter().flat_map(|f| f.migrations()).collect();
    let location = bootstrap.db.location();
    let (outcome, applied) =
        database::prepare_database(&db, &location, &opts.env, &data_root, migrations).await?;
    let db_backend = db.backend();

    let validators: Vec<ConfigValidator> = features
        .iter()
        .flat_map(|feature| feature.config_validators())
        .chain([mydia_net::validate_proxy as ConfigValidator])
        .collect();
    let loaded = load_with_validators(&opts, &db, &validators).await?;
    let config = ConfigHandle::new_with_validators(loaded, opts, validators);
    // `config/runtime.exs` ensures the self-signed certificate at boot when
    // the player is on, and the HTTPS listener uses it.
    let certificate = if player_enabled {
        let dir = mydia_remote_access::certificates::data_dir(&config.current());
        Some(
            mydia_remote_access::certificates::ensure_certificate(&dir)
                .map_err(|error| BootError::Certificate(error.to_string()))?,
        )
    } else {
        None
    };
    let settings = settings_registry(&features)?;

    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let ctx = ProvideCtx {
        db,
        events: EventBus::new(EVENT_BUS_CAPACITY),
        clock,
        config,
    };
    let mut services = ServicesBuilder::default();
    // Filled by `app` once the schema is built; slices look it up at runtime.
    services
        .insert(Arc::new(GraphqlHandle::default()))
        .map_err(|message| BootError::Feature {
            feature: "graphql",
            message,
        })?;
    // The job engine started below shares this handle, so inserts through
    // it wake the queues.
    let jobs = mydia_jobs::Jobs::new(ctx.db.clone(), ctx.clock.clone());
    services
        .insert(Arc::new(jobs.clone()))
        .map_err(|message| BootError::Feature {
            feature: "jobs",
            message,
        })?;
    // Off, nothing records requests: [`app`] adds the layer when it is here.
    if mydia_system::metrics::is_enabled(&ctx.config.current()) {
        services
            .insert(Arc::new(HttpMetrics::default()))
            .map_err(|message| BootError::Feature {
                feature: "metrics",
                message,
            })?;
    }
    // The admin jobs page lists these schedules and triggers them by hand.
    let cron = feature_cron(&features, player_enabled);
    services
        .insert(Arc::new(mydia_jobs::Crontab::new(cron.clone())))
        .map_err(|message| BootError::Feature {
            feature: "jobs",
            message,
        })?;
    for feature in &features {
        feature
            .provide(&ctx, &mut services)
            .map_err(|message| BootError::Feature {
                feature: feature.name(),
                message,
            })?;
    }

    let state = AppState {
        db: ctx.db,
        events: ctx.events,
        config: ctx.config,
        clock: ctx.clock,
        services: services.build(),
        settings: Arc::new(settings),
    };
    mydia_system::tools::apply_lookup(&state.config.current());
    for feature in &features {
        feature.start(&state);
    }
    for feature in &features {
        feature.after_start(&state).await;
    }
    let engine = start_jobs(jobs, &state, &features, player_enabled, cron).await?;
    let router = app(state.clone(), &features);

    let target = SocketAddr::new(ip, bootstrap.server.port);
    let listener = TcpListener::bind(target)
        .await
        .map_err(|source| BootError::Bind {
            addr: target.to_string(),
            source,
        })?;
    let addr = listener.local_addr().map_err(|source| BootError::Bind {
        addr: target.to_string(),
        source,
    })?;
    let https = match &certificate {
        Some(info) if player_enabled => {
            let acceptor = tls_acceptor(info)?;
            let target = SocketAddr::new(ip, https_port);
            let tls_listener =
                TcpListener::bind(target)
                    .await
                    .map_err(|source| BootError::Bind {
                        addr: target.to_string(),
                        source,
                    })?;
            let https_addr = tls_listener
                .local_addr()
                .map_err(|source| BootError::Bind {
                    addr: target.to_string(),
                    source,
                })?;
            tracing::info!(%https_addr, "mydia HTTPS listening");
            // `tap_io` gives the custom listener axum's generic
            // `ConnectInfo<SocketAddr>` implementation.
            Some(TlsListener::new(tls_listener, acceptor).tap_io(|_| {}))
        }
        _ => None,
    };
    let https_addr = https.as_ref().and_then(|l| l.local_addr().ok());
    let admin_channel = admin_channel::start(&state, &data_root).await;
    log_started(
        addr,
        db_backend,
        &bootstrap.db.location(),
        outcome,
        &applied,
    );

    let services = state.services.clone();
    let handle = tokio::spawn(async move {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let shutdown_task = tokio::spawn(async move {
            shutdown.await;
            let _ = shutdown_tx.send(true);
        });
        let reloads = tokio::spawn(watch_tool_config_reloads(
            state.events.clone(),
            state.config.clone(),
            state.services.clone(),
            shutdown_rx.clone(),
        ));
        let http = axum::serve(
            listener,
            router
                .clone()
                .into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(wait_for_shutdown(shutdown_rx.clone()));
        let drained = {
            let shutdown = wait_for_shutdown(shutdown_rx.clone());
            async move {
                shutdown.await;
                tokio::time::sleep(HTTP_SHUTDOWN_GRACE).await;
            }
        };
        let serve = async move {
            let Some(tls_listener) = https else {
                return http.await;
            };
            let https = axum::serve(
                tls_listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(wait_for_shutdown(shutdown_rx));
            let http = http.into_future();
            let https = https.into_future();
            let (http, https) = tokio::join!(http, https);
            http.and(https)
        };
        let served = tokio::select! {
            served = serve => served,
            () = drained => Ok(()),
        };
        let _ = shutdown_task.await;
        reloads.abort();
        engine.shutdown(JOBS_SHUTDOWN_GRACE).await;
        for feature in features.iter().rev() {
            feature.stop(&state).await;
        }
        if let Some(channel) = admin_channel {
            channel.stop().await;
        }
        state.db.close().await;
        served
    });
    Ok(BoundServer {
        addr,
        https_addr,
        handle,
        services,
    })
}

/// `HTTPS_PORT`, 4443 when unset (`config/runtime.exs`).
fn https_port(env: &HashMap<String, String>) -> Result<u16, BootError> {
    match env.get("HTTPS_PORT").map(|raw| raw.trim()) {
        None => Ok(4443),
        Some(raw) => raw.parse::<u16>().map_err(|_| {
            BootError::BindIp(format!("HTTPS_PORT must be a port number, got: {raw:?}"))
        }),
    }
}

async fn wait_for_shutdown(mut shutdown: watch::Receiver<bool>) {
    while !*shutdown.borrow() && shutdown.changed().await.is_ok() {}
}

/// Rebuilds the tool lookup and asks the provisioner to recheck after every
/// `settings.config_reloaded`; stops when the server shuts down.
async fn watch_tool_config_reloads(
    events: EventBus,
    config: ConfigHandle,
    services: mydia_http::services::Services,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut reloads = events.subscribe::<mydia_settings::ConfigReloaded>();
    loop {
        if *shutdown.borrow() {
            break;
        }
        tokio::select! {
            _ = shutdown.changed() => break,
            result = reloads.recv() => match result {
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    let current = config.current();
                    mydia_system::tools::apply_lookup(&current);
                    if let Some(provisioner) =
                        services.get::<mydia_system::tools::ToolsProvisioner>()
                    {
                        provisioner.on_config_reload(&current);
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            },
        }
    }
}

#[expect(deprecated, reason = "ring is the TLS provider this build ships")]
fn tls_acceptor(info: &mydia_remote_access::CertificateInfo) -> Result<TlsAcceptor, BootError> {
    // The ring provider is already installed by mydia-net in normal runs;
    // installing it again is a no-op.
    #[expect(
        deprecated,
        reason = "the ring provider iroh's TLS uses; the post-quantum one needs aws-lc-rs"
    )]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let fail = |message: String| BootError::Tls(message);
    let cert_bytes = std::fs::read(&info.cert_path)
        .map_err(|e| fail(format!("cannot read {}: {e}", info.cert_path.display())))?;
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&cert_bytes)
        .collect::<Result<_, _>>()
        .map_err(|e| fail(format!("invalid certificate: {e}")))?;
    let key_bytes = std::fs::read(&info.key_path)
        .map_err(|e| fail(format!("cannot read {}: {e}", info.key_path.display())))?;
    let key = PrivateKeyDer::from_pem_slice(&key_bytes)
        .map_err(|e| fail(format!("invalid private key: {e}")))?;
    let mut config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| fail(format!("TLS protocol versions: {e}")))?
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .map_err(|e| fail(format!("invalid certificate and key: {e}")))?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// A TCP listener that completes the TLS handshake before handing a
/// connection to axum.
struct TlsListener {
    inner: TcpListener,
    acceptor: TlsAcceptor,
}

impl TlsListener {
    fn new(inner: TcpListener, acceptor: TlsAcceptor) -> Self {
        Self { inner, acceptor }
    }
}

impl Listener for TlsListener {
    type Io = tokio_rustls::server::TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.inner.accept().await {
                Ok((stream, addr)) => match self.acceptor.accept(stream).await {
                    Ok(tls) => return (tls, addr),
                    Err(error) => tracing::debug!(%error, "HTTPS handshake failed"),
                },
                Err(error) => {
                    tracing::error!(%error, "HTTPS accept error");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }
}

/// Elixir `Mydia.Player`'s `@player_queues`: queues that run only while the
/// player is on; their cron entries are pruned with them
/// (`Mydia.Player.prune_oban_config/2`).
const PLAYER_QUEUES: &[&str] = &[mydia_library::segments::SEGMENTS_QUEUE];

/// Every feature's cron entries, minus the player's when the player is off.
fn feature_cron(features: &[Arc<dyn Feature>], player_enabled: bool) -> Vec<mydia_jobs::CronEntry> {
    features
        .iter()
        .flat_map(|f| f.cron())
        .filter(|entry| player_enabled || !PLAYER_QUEUES.contains(&entry.worker.queue))
        .collect()
}

/// Builds the job engine from every feature's workers and cron entries
/// and starts it (boot reset of stale `executing` rows, then the queues).
async fn start_jobs(
    jobs: mydia_jobs::Jobs,
    state: &AppState,
    features: &[Arc<dyn Feature>],
    player_enabled: bool,
    cron: Vec<mydia_jobs::CronEntry>,
) -> Result<mydia_jobs::Engine, BootError> {
    let fail = |err: mydia_jobs::JobsError| BootError::Feature {
        feature: "jobs",
        message: err.to_string(),
    };
    let mut builder = mydia_jobs::Engine::builder(jobs)
        .config(mydia_jobs::JobsConfig::from_config(&state.config.current()))
        .events(state.events.clone())
        .workers(features.iter().flat_map(|f| f.workers(state)))
        .cron(cron);
    if !player_enabled {
        for queue in PLAYER_QUEUES {
            builder = builder.without_queue(queue);
        }
    }
    // Failed attempts reach the system slice's error tracker.
    if let Some(reporter) = state
        .services
        .get::<dyn mydia_core::error_report::ErrorReporter>()
    {
        builder = builder.error_reporter(reporter);
    }
    let engine = builder.build().map_err(fail)?;
    engine.start().await.map_err(fail)?;
    Ok(engine)
}

/// Names the deprecated variables in use, once per start. They keep working,
/// so this is information and not a warning.
fn log_deprecated_env(env: &HashMap<String, String>) {
    let in_use: Vec<String> = mydia_config::deprecated_env_in_use(env)
        .into_iter()
        .map(|(old, new)| format!("{old} (now {new})"))
        .collect();
    if !in_use.is_empty() {
        tracing::info!(
            "environment variables with deprecated names, which keep working: {}",
            in_use.join(", ")
        );
    }
}

/// Elixir refuses to start in production unless both secrets have at least 32
/// characters; so do we. The values are never echoed.
fn check_secrets(server: &ServerConfig, env: &HashMap<String, String>) -> Result<(), ConfigError> {
    for (key, variable, value) in [
        (
            "server.secret_key_base",
            "SECRET_KEY",
            &server.secret_key_base,
        ),
        (
            "server.guardian_secret_key",
            "JWT_SECRET_KEY",
            &server.guardian_secret_key,
        ),
    ] {
        let len = value.as_deref().map_or(0, |s| s.trim().chars().count());
        if len < MIN_SECRET_LEN {
            // Name the deprecated variable when it holds the short value.
            let variable = mydia_config::deprecated_env_in_use(env)
                .into_iter()
                .find_map(|(old, new)| (new == variable).then_some(old))
                .unwrap_or(variable);
            return Err(ConfigError::Section {
                section: "server".to_owned(),
                message: format!(
                    "`{key}` (environment variable {variable}) must be set to at least \
                     {MIN_SECRET_LEN} characters"
                ),
            });
        }
    }
    Ok(())
}

fn log_started(
    addr: SocketAddr,
    backend: Backend,
    location: &str,
    outcome: MigrateOutcome,
    applied: &[String],
) {
    if let Some(warning) = fresh_database_warning(backend, location, outcome) {
        tracing::warn!(?backend, %location, "{warning}");
    }
    tracing::info!(
        %addr,
        ?backend,
        %location,
        ?outcome,
        applied = applied.len(),
        "mydia listening"
    );
}

/// The warning to log when startup created a new, empty database: an
/// operator who meant to point at an existing one (say, a Postgres user who
/// forgot `DATABASE_TYPE`) must notice. `location` carries no credentials
/// (see [`mydia_db::location`]).
fn fresh_database_warning(
    backend: Backend,
    location: &str,
    outcome: MigrateOutcome,
) -> Option<String> {
    let backend = match backend {
        Backend::Sqlite => "SQLite",
        Backend::Postgres => "Postgres",
    };
    (outcome == MigrateOutcome::Installed).then(|| {
        format!(
            "created a new, empty {backend} database at {location}; if you meant to use an \
             existing mydia database, check DATABASE_TYPE, DATABASE_URL and DATABASE_PATH"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_disabled_prunes_the_segment_scheduler_cron() {
        mydia_library::player_switch::set_for_test(true);
        let features = features();
        let on = feature_cron(&features, true);
        assert!(
            on.iter()
                .any(|entry| { entry.worker.name == "Mydia.Jobs.SegmentDetectionScheduler" })
        );
        let off = feature_cron(&features, false);
        assert!(
            off.iter()
                .all(|entry| entry.worker.name != "Mydia.Jobs.SegmentDetectionScheduler")
        );
        assert!(
            off.iter()
                .any(|entry| entry.worker.name == "Mydia.Jobs.FileAnalysis")
        );
    }

    #[test]
    fn warns_only_when_a_fresh_database_was_created() {
        let warning =
            fresh_database_warning(Backend::Sqlite, "mydia_dev.db", MigrateOutcome::Installed);
        assert_eq!(
            warning.as_deref(),
            Some(
                "created a new, empty SQLite database at mydia_dev.db; if you meant to use an \
                 existing mydia database, check DATABASE_TYPE, DATABASE_URL and DATABASE_PATH"
            )
        );
        for outcome in [
            MigrateOutcome::AlreadyCurrent,
            MigrateOutcome::Adopted {
                elixir_version: mydia_db::BASELINE_ELIXIR_VERSION,
            },
        ] {
            assert_eq!(
                fresh_database_warning(Backend::Postgres, "h:5432/db", outcome),
                None
            );
        }
    }
}

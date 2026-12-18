//! The `mydia` server: boot sequence, router assembly, embedded SPA.

mod features;
pub mod graphql;
pub mod logging;
pub mod shell;
pub mod spa;

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::routing::get;
use mydia_config::{
    ConfigError, ConfigHandle, LoadOptions, ServerConfig, SettingsRegistry, load, load_bootstrap,
};
use mydia_core::clock::{Clock, SystemClock};
use mydia_db::{Backend, DbError, MigrateOutcome, Migration, connect, migrate};
use mydia_events::EventBus;
use mydia_graphql::GraphqlHandle;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx, api_router};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub use features::features;

/// Capacity of each event-bus channel.
const EVENT_BUS_CAPACITY: usize = 1024;

/// How long shutdown waits for running jobs (Oban's `shutdown_grace_period`).
pub const JOBS_SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(15);

/// Shortest accepted `server.guardian_secret_key`, after trimming.
const MIN_GUARDIAN_SECRET_LEN: usize = 32;

/// Why the server could not start.
#[derive(Debug, thiserror::Error)]
pub enum BootError {
    #[error("configuration: {0}")]
    Config(#[from] ConfigError),
    #[error("{0}")]
    Database(#[from] DbError),
    #[error("feature `{feature}`: {message}")]
    Feature {
        feature: &'static str,
        message: String,
    },
    #[error("cannot listen on {addr}: {source}")]
    Bind {
        addr: String,
        source: std::io::Error,
    },
}

/// A running server.
#[derive(Debug)]
pub struct BoundServer {
    /// The address actually bound (useful with port `0`).
    pub addr: SocketAddr,
    /// Completes when the server has shut down.
    pub handle: JoinHandle<std::io::Result<()>>,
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
    let browser = features
        .iter()
        .fold(Router::new(), |router, f| router.merge(f.browser_routes()))
        .with_state(state.clone());
    api_router(state, features)
        .merge(graphql)
        .merge(browser)
        // The sign-in pages are SPA routes that the browser routes' wildcard
        // (`/auth/{provider}`) or their own POST-only route would otherwise
        // answer (404 / 405).
        .route("/auth/login", get(spa::serve))
        .route("/auth/login/totp", get(spa::serve))
        .fallback(spa::serve)
        // ENABLE_PLAYER=false answers 404 for every player path, whichever
        // slice serves it (`mydia_streaming::player_switch`).
        .layer(mydia_streaming::player_switch::layer())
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
/// short guardian secret), database and migrations, full config, settings
/// registry, each feature's `provide`, state, each feature's `start` and
/// `after_start`, the job engine (every feature's `workers` and `cron`; boot
/// reset, then the queues), router, bind. Serves until `shutdown` resolves,
/// then stops the job engine ([`JOBS_SHUTDOWN_GRACE`]) and runs each
/// feature's `stop` (in reverse order) before the handle completes.
pub async fn run_with(
    opts: LoadOptions,
    features: Vec<Arc<dyn Feature>>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<BoundServer, BootError> {
    let bootstrap = load_bootstrap(&opts)?;
    check_guardian_secret(&bootstrap.server)?;

    let db = connect(&bootstrap.db).await?;
    let migrations: Vec<Migration> = features.iter().flat_map(|f| f.migrations()).collect();
    let (outcome, applied) = migrate(&db, migrations).await?;
    let db_backend = db.backend();

    let config = ConfigHandle::new(load(&opts, &db).await?, opts);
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
    // The admin jobs page lists these schedules and triggers them by hand.
    services
        .insert(Arc::new(mydia_jobs::Crontab::new(
            features.iter().flat_map(|f| f.cron()),
        )))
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
    for feature in &features {
        feature.start(&state);
    }
    for feature in &features {
        feature.after_start(&state).await;
    }
    let engine = start_jobs(jobs, &state, &features).await?;
    let router = app(state.clone(), &features);

    let target = format!("{}:{}", bootstrap.server.host, bootstrap.server.port);
    let listener = TcpListener::bind(&target)
        .await
        .map_err(|source| BootError::Bind {
            addr: target.clone(),
            source,
        })?;
    let addr = listener.local_addr().map_err(|source| BootError::Bind {
        addr: target,
        source,
    })?;
    log_started(
        addr,
        db_backend,
        &bootstrap.db.location(),
        outcome,
        &applied,
    );

    let services = state.services.clone();
    let handle = tokio::spawn(async move {
        let served = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(shutdown)
        .await;
        engine.shutdown(JOBS_SHUTDOWN_GRACE).await;
        for feature in features.iter().rev() {
            feature.stop(&state).await;
        }
        served
    });
    Ok(BoundServer {
        addr,
        handle,
        services,
    })
}

/// Builds the job engine from every feature's workers and cron entries
/// and starts it (boot reset of stale `executing` rows, then the queues).
async fn start_jobs(
    jobs: mydia_jobs::Jobs,
    state: &AppState,
    features: &[Arc<dyn Feature>],
) -> Result<mydia_jobs::Engine, BootError> {
    let fail = |err: mydia_jobs::JobsError| BootError::Feature {
        feature: "jobs",
        message: err.to_string(),
    };
    let engine = mydia_jobs::Engine::builder(jobs)
        .config(mydia_jobs::JobsConfig::from_config(&state.config.current()))
        .events(state.events.clone())
        .workers(features.iter().flat_map(|f| f.workers(state)))
        .cron(features.iter().flat_map(|f| f.cron()))
        .build()
        .map_err(fail)?;
    engine.start().await.map_err(fail)?;
    Ok(engine)
}

/// Elixir refuses to start in production without a guardian secret of at
/// least 32 characters; so do we. The value is never echoed.
fn check_guardian_secret(server: &ServerConfig) -> Result<(), ConfigError> {
    let len = server
        .guardian_secret_key
        .as_deref()
        .map_or(0, |s| s.trim().chars().count());
    if len >= MIN_GUARDIAN_SECRET_LEN {
        return Ok(());
    }
    Err(ConfigError::Section {
        section: "server".to_owned(),
        message: format!(
            "`server.guardian_secret_key` (environment variable GUARDIAN_SECRET_KEY) must be set \
             to at least {MIN_GUARDIAN_SECRET_LEN} characters"
        ),
    })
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

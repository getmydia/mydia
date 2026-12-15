//! The `mydia` server: boot sequence, router assembly, embedded SPA.

mod features;
pub mod spa;

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use mydia_config::{ConfigError, LoadOptions, load, load_bootstrap};
use mydia_core::clock::SystemClock;
use mydia_db::{DbError, MigrateOutcome, Migration, connect, migrate};
use mydia_events::EventBus;
use mydia_http::{AppState, api_router};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub use features::features;

/// Capacity of each event-bus channel.
const EVENT_BUS_CAPACITY: usize = 1024;

/// Why the server could not start.
#[derive(Debug, thiserror::Error)]
pub enum BootError {
    #[error("configuration: {0}")]
    Config(#[from] ConfigError),
    #[error("{0}")]
    Database(#[from] DbError),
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
}

/// The full application: the API router with the SPA as fallback for every
/// path outside `/api`.
pub fn app(state: AppState) -> Router {
    api_router(state, &features()).fallback(spa::serve)
}

/// Boots the server: config, database, migrations, full config, router, bind.
/// Serves until `shutdown` resolves.
pub async fn run(
    opts: LoadOptions,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Result<BoundServer, BootError> {
    let bootstrap = load_bootstrap(&opts)?;
    let db = connect(&bootstrap.db).await?;
    let features = features();
    let migrations: Vec<Migration> = features.iter().flat_map(|f| f.migrations()).collect();
    let (outcome, applied) = migrate(&db, migrations).await?;
    let config = load(&opts, &db).await?;

    let state = AppState {
        db,
        events: EventBus::new(EVENT_BUS_CAPACITY),
        config: Arc::new(config),
        clock: Arc::new(SystemClock),
    };
    let router = app(state);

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
    log_started(addr, outcome, &applied);

    let handle = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown)
            .await
    });
    Ok(BoundServer { addr, handle })
}

fn log_started(addr: SocketAddr, outcome: MigrateOutcome, applied: &[String]) {
    tracing::info!(%addr, ?outcome, applied = applied.len(), "mydia listening");
}

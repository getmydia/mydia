use std::sync::Arc;

use mydia_config::Config;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_events::EventBus;

/// Shared state handed to every handler.
#[derive(Clone)]
pub struct AppState {
    pub db: Db,
    pub events: EventBus,
    pub config: Arc<Config>,
    pub clock: Arc<dyn Clock>,
}

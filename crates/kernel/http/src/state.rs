use std::sync::Arc;

use mydia_config::{ConfigHandle, SettingsRegistry};
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_events::EventBus;

use crate::services::Services;

/// Shared state handed to every handler.
#[derive(Clone)]
pub struct AppState {
    pub db: Db,
    pub events: EventBus,
    pub config: ConfigHandle,
    pub clock: Arc<dyn Clock>,
    pub services: Services,
    pub settings: Arc<SettingsRegistry>,
}

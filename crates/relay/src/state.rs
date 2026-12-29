//! Shared application state.

use std::sync::Arc;

use mydia_core::clock::Clock;
use mydia_db::Db;

use crate::cache::{Cache, RedisHandle};
use crate::config::Config;
use crate::dashboard::auth::Gate;
use crate::feedback::notifier::Notifier;
use crate::ops::metrics::Metrics;
use crate::ops::rate_limit::RateLimiter;
use crate::pairing::Pairing;
use crate::player_logs::ReportBudget;
use crate::proxy::tvdb_auth::TvdbAuth;
use crate::update_check::releases::Releases;
use crate::upstream::Upstreams;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: Db,
    pub cache: Arc<Cache>,
    pub redis: Option<RedisHandle>,
    pub clock: Arc<dyn Clock>,
    pub upstreams: Arc<Upstreams>,
    pub metrics: Arc<Metrics>,
    pub rate_limiter: Arc<RateLimiter>,
    /// `MetadataRelay.TVDB.Auth`.
    pub tvdb_auth: Arc<TvdbAuth>,
    /// `MetadataRelay.Pairing` and its fallback table.
    pub pairing: Arc<Pairing>,
    /// `MetadataRelay.PlayerLogs.ReportBudget`.
    pub report_budget: Arc<ReportBudget>,
    /// `MetadataRelay.Mailer`: how maintainer mail is sent.
    pub notifier: Arc<dyn Notifier>,
    /// `MetadataRelay.UpdateCheck.Releases`.
    pub releases: Arc<Releases>,
    /// The dashboards' sign-in.
    pub dashboard_gate: Arc<Gate>,
}

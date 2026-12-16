//! The `library_api` feature slice: Elixir's Library API, a second GraphQL
//! schema served at `/api/library/graphql`. See `AGENTS.md` for what it
//! owns.

pub mod entities;
pub mod event_feed;
pub mod http;
pub mod revisions;
pub mod schema;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use chrono::{NaiveTime, TimeDelta, Utc};
use mydia_config::Config;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, BoxedFuture, Feature, ProvideCtx};
use mydia_library::Library;

use crate::http::EnvKey;

/// Shortest accepted `LIBRARY_API_KEY`, after trimming
/// (`Release.Env.fetch_optional_secret/2`).
const MIN_ENV_KEY_LEN: usize = 32;

/// The `library_api` slice: `/api/library/graphql` and the revision clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct LibraryApiFeature;

/// `LIBRARY_API_KEY`: unset or blank is no key; a value shorter than 32
/// characters (trimmed) refuses to boot, as Elixir's runtime config does.
pub fn env_key(config: &Config) -> Result<EnvKey, String> {
    let name = "LIBRARY_API_KEY";
    let Some(value) = config.env_with_prefix(name).get(name).cloned() else {
        return Ok(EnvKey(None));
    };
    let trimmed = value.trim().chars().count();
    if trimmed == 0 {
        return Ok(EnvKey(None));
    }
    if trimmed < MIN_ENV_KEY_LEN {
        let plural = if trimmed == 1 { "" } else { "s" };
        return Err(format!(
            "environment variable {name} is too short ({trimmed} character{plural}; at least \
             {MIN_ENV_KEY_LEN} are required for a secret).\n\nA short or predictable value here \
             can be brute-forced or guessed.\nGenerate one with: openssl rand -hex 32"
        ));
    }
    Ok(EnvKey(Some(Arc::from(value.as_str()))))
}

/// Runs the revision clock sweep for today's UTC date and logs the result.
async fn run_clock(state: &AppState, when: &str) {
    let library = Library::from_state(state);
    let today = state.clock.now().date_naive();
    match revisions::catch_up(&state.db, &library, today).await {
        Ok(marked) => tracing::info!(
            "Advanced the library revision clock {when}, marked {marked} media item(s)"
        ),
        Err(error) => tracing::error!(%error, "Library revision clock catch-up failed {when}"),
    }
}

/// How long until the next 00:05 UTC, the Elixir cron's `5 0 * * *`.
fn until_next_tick(now: chrono::DateTime<Utc>) -> Duration {
    let tick = NaiveTime::from_hms_opt(0, 5, 0).unwrap_or_default();
    let today = now.date_naive().and_time(tick).and_utc();
    let next = if today > now {
        today
    } else {
        today + TimeDelta::days(1)
    };
    (next - now).to_std().unwrap_or(Duration::from_mins(1))
}

impl Feature for LibraryApiFeature {
    fn name(&self) -> &'static str {
        "library-api"
    }

    fn legacy_routes(&self) -> Router<AppState> {
        http::routes(schema::schema())
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        services.insert(Arc::new(env_key(&ctx.config.current())?))
    }

    /// `Mydia.Jobs.LibraryRevisionClock` (cron `5 0 * * *`): a task that
    /// sleeps until 00:05 UTC and sweeps. A failed sweep is logged and
    /// retried at the next tick (Elixir retries up to five times).
    // SIMPLIFIED(job:Mydia.Jobs.LibraryRevisionClock): a tokio timer, not a jobs-kernel worker; no retries (Elixir: max_attempts 5). Move onto mydia-jobs.
    fn start(&self, state: &AppState) {
        let state = state.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(until_next_tick(state.clock.now())).await;
                run_clock(&state, "at the daily tick").await;
            }
        });
    }

    /// `RevisionClockBootstrap`: the sweep runs once before the server
    /// listens, so a day missed while the server was down is caught up
    /// before any request. Elixir stops the boot when it fails; here the
    /// failure is logged (`Feature::after_start` cannot abort boot).
    fn after_start(&self, state: &AppState) -> BoxedFuture {
        let state = state.clone();
        Box::pin(async move { run_clock(&state, "at startup").await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_tick_is_five_past_midnight_utc() {
        let at = |s: &str| {
            chrono::DateTime::parse_from_rfc3339(s)
                .unwrap_or_default()
                .with_timezone(&Utc)
        };
        assert_eq!(
            until_next_tick(at("2026-05-01T00:00:00Z")),
            Duration::from_mins(5)
        );
        assert_eq!(
            until_next_tick(at("2026-05-01T00:05:00Z")),
            Duration::from_hours(24)
        );
        assert_eq!(
            until_next_tick(at("2026-05-01T23:05:00Z")),
            Duration::from_hours(1)
        );
    }
}

//! The `library_api` feature slice: Elixir's Library API, a second GraphQL
//! schema served at `/api/library/graphql`. See `AGENTS.md` for what it
//! owns.

pub mod add;
pub mod api;
pub mod entities;
pub mod event_feed;
pub mod http;
pub mod late_revisions;
pub mod revisions;
pub mod schema;
pub mod search;
pub mod uncommitted_revisions;
mod writes;

use std::sync::Arc;

use axum::Router;
use mydia_config::Config;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, BoxedFuture, Feature, ProvideCtx};
use mydia_jobs::{CronEntry, Job, Outcome, Worker, WorkerDef};
use mydia_library::Library;
use mydia_library::hooks::{AddPreferences, UserAddPreferences};
use utoipa::OpenApi as _;
use uuid::Uuid;

use crate::http::EnvKey;

/// Shortest accepted `LIBRARY_API_KEY`, after trimming
/// (`Release.Env.fetch_optional_secret/2`).
const MIN_ENV_KEY_LEN: usize = 32;

/// `use Oban.Worker, queue: :maintenance, max_attempts: 5`.
pub const LIBRARY_REVISION_CLOCK: WorkerDef = WorkerDef::new("Mydia.Jobs.LibraryRevisionClock")
    .queue("maintenance")
    .max_attempts(5);

/// Daily Oban worker around `revisions::catch_up`.
pub struct LibraryRevisionClockWorker {
    state: AppState,
}

impl LibraryRevisionClockWorker {
    pub fn new(state: AppState) -> Self {
        Self { state }
    }
}

#[mydia_jobs::async_trait]
impl Worker for LibraryRevisionClockWorker {
    fn def(&self) -> &WorkerDef {
        &LIBRARY_REVISION_CLOCK
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        let library = Library::from_state(&self.state);
        let today = self.state.clock.now().date_naive();
        match revisions::catch_up(&self.state.db, &library, today).await {
            Ok(marked) => {
                tracing::info!("Library revision clock advanced, marked {marked} media item(s)");
                Outcome::Ok
            }
            Err(error) => {
                tracing::error!(%error, "Library revision clock failed");
                Outcome::Error(error.to_string())
            }
        }
    }
}

/// The `AddPreferences` hook over `accounts`: maps the stored `add_*`
/// preference keys onto [`UserAddPreferences`].
struct AccountsAddPreferences {
    accounts: mydia_accounts::Accounts,
}

#[async_trait::async_trait]
impl AddPreferences for AccountsAddPreferences {
    async fn add_preferences(&self, user_id: Uuid) -> Result<UserAddPreferences, String> {
        let prefs = self
            .accounts
            .preferences(user_id)
            .await
            .map_err(|error| error.to_string())?;
        let text = |key: &str| {
            prefs
                .get(key)
                .and_then(serde_json::Value::as_str)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        let boolean = |key: &str| prefs.get(key).and_then(serde_json::Value::as_bool);
        let quality_profile_id =
            text("add_quality_profile_id").and_then(|raw| Uuid::parse_str(&raw).ok());
        Ok(UserAddPreferences {
            movie_library_path_id: text("add_movie_library_path_id"),
            series_library_path_id: text("add_series_library_path_id"),
            quality_profile_id,
            monitored: boolean("add_monitored"),
            season_monitoring: text("add_season_monitoring"),
            search_on_add: boolean("add_search_on_add"),
        })
    }
}

/// The `indexers` `UpgradeFinalize` hook provider: delegates the worker's
/// call to the library slice's `Mydia.Upgrades.finalize_upgrade/1`.
/// `provide` registers it; `start` fills it with `Library::from_state` once
/// every slice's hooks are available.
#[derive(Default)]
pub struct LibraryUpgradeFinalizeProvider {
    library: std::sync::OnceLock<Library>,
}

impl LibraryUpgradeFinalizeProvider {
    pub fn configure(&self, library: Library) {
        let _ = self.library.set(library);
    }
}

#[async_trait::async_trait]
impl mydia_indexers::hooks::UpgradeFinalize for LibraryUpgradeFinalizeProvider {
    async fn finalize(&self, media_file_id: Uuid) -> Result<(), String> {
        let Some(library) = self.library.get() else {
            return Err("UpgradeFinalize provider is not configured".to_owned());
        };
        library
            .finalize_upgrade(media_file_id)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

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

impl Feature for LibraryApiFeature {
    fn name(&self) -> &'static str {
        "library-api"
    }

    fn migrations(&self) -> Vec<mydia_db::Migration> {
        let mut migrations = late_revisions::migrations();
        migrations.extend(uncommitted_revisions::migrations());
        migrations
    }

    fn legacy_routes(&self) -> Router<AppState> {
        http::routes(schema::schema()).merge(api::routes())
    }

    fn legacy_openapi(&self) -> utoipa::openapi::OpenApi {
        api::Doc::openapi()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        services.insert(Arc::new(env_key(&ctx.config.current())?))?;
        let accounts =
            mydia_accounts::Accounts::new(ctx.db.clone(), ctx.clock.clone(), ctx.events.clone());
        services.insert::<dyn AddPreferences>(Arc::new(AccountsAddPreferences { accounts }))?;
        let finalize = Arc::new(LibraryUpgradeFinalizeProvider::default());
        services.insert::<dyn mydia_indexers::hooks::UpgradeFinalize>(finalize.clone())?;
        services.insert(finalize)?;
        Ok(())
    }

    /// Fills the `UpgradeFinalize` provider with the library service over the
    /// finished `Services` registry (all cross-slice hooks resolve here).
    fn start(&self, state: &AppState) {
        if let Some(provider) = state.services.get::<LibraryUpgradeFinalizeProvider>() {
            provider.configure(Library::from_state(state));
        }
    }

    /// `RevisionClockBootstrap`: the sweep runs once before the server
    /// listens, so a day missed while the server was down is caught up
    /// before any request. Elixir stops the boot when it fails; here the
    /// failure is logged (`Feature::after_start` cannot abort boot).
    fn after_start(&self, state: &AppState) -> BoxedFuture {
        let state = state.clone();
        Box::pin(async move { run_clock(&state, "at startup").await })
    }

    fn workers(&self, state: &AppState) -> Vec<Arc<dyn Worker>> {
        vec![Arc::new(LibraryRevisionClockWorker::new(state.clone()))]
    }

    fn cron(&self) -> Vec<CronEntry> {
        vec![CronEntry::new("5 0 * * *", LIBRARY_REVISION_CLOCK)]
    }
}

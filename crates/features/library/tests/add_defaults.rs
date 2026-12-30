//! `Mydia.Media.AddDefaults.resolve/3`: the per-field fallback chain an add
//! uses (explicit override, movie franchise library, user preference,
//! instance setting, default library, first candidate).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup or assertion failure must fail the test; one scenario walks every layer"
)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{TimeZone as _, Utc};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_library::Library;
use mydia_library::add_defaults::{AddDefaults, AddDefaultsOptions};
use mydia_library::hooks::{
    AddPreferences, LibraryPathData, LibraryPathDirectory, ScanRecord, UserAddPreferences,
};
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

fn clock() -> Arc<FixedClock> {
    Arc::new(FixedClock::new(
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
    ))
}

fn lp(id: &str, path: &str, kind: &str, monitored: bool) -> LibraryPathData {
    LibraryPathData {
        id: id.to_owned(),
        path: path.to_owned(),
        r#type: kind.to_owned(),
        monitored,
        scan_interval: None,
        last_scan_at: None,
        auto_organize: false,
        auto_import: false,
        write_nfo: false,
        auto_rename: false,
        tv_metadata_source: None,
    }
}

struct Paths {
    entries: Vec<LibraryPathData>,
    default_movies: Option<String>,
    default_series: Option<String>,
    disabled: HashSet<String>,
}

impl Paths {
    fn new(entries: Vec<LibraryPathData>) -> Self {
        Self {
            entries,
            default_movies: None,
            default_series: None,
            disabled: HashSet::new(),
        }
    }

    fn with_defaults(mut self, movies: &str, series: &str) -> Self {
        self.default_movies = Some(movies.to_owned());
        self.default_series = Some(series.to_owned());
        self
    }

    fn disabled(mut self, id: &str) -> Self {
        self.disabled.insert(id.to_owned());
        self
    }
}

#[async_trait]
impl LibraryPathDirectory for Paths {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self
            .entries
            .iter()
            .filter(|p| !self.disabled.contains(&p.id))
            .cloned()
            .collect())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self.entries.iter().find(|p| p.id == id).cloned())
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(self
            .entries
            .iter()
            .filter_map(|p| {
                let id = Uuid::parse_str(&p.id).ok()?;
                ids.contains(&id).then(|| (id, p.path.clone()))
            })
            .collect())
    }

    async fn category_paths(&self, _id: &str) -> Result<BTreeMap<String, String>, String> {
        Ok(BTreeMap::new())
    }

    async fn disabled(&self, id: &str) -> Result<bool, String> {
        Ok(self.disabled.contains(id))
    }

    async fn default_path(&self, kind: &str) -> Result<Option<LibraryPathData>, String> {
        let id = match kind {
            "movies" => self.default_movies.as_deref(),
            "series" => self.default_series.as_deref(),
            _ => None,
        };
        Ok(id.and_then(|id| self.entries.iter().find(|p| p.id == id).cloned()))
    }

    async fn record_scan(&self, _id: Uuid, _record: ScanRecord) -> Result<(), String> {
        Ok(())
    }
}

struct Prefs(UserAddPreferences);

#[async_trait]
impl AddPreferences for Prefs {
    async fn add_preferences(&self, _user_id: Uuid) -> Result<UserAddPreferences, String> {
        Ok(self.0.clone())
    }
}

async fn config(db: &Db, env: &[(&str, &str)]) -> ConfigHandle {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
    };
    ConfigHandle::new(load(&opts, db).await.unwrap(), opts)
}

fn library(
    db: &Db,
    config: &ConfigHandle,
    paths: Paths,
    prefs: Option<UserAddPreferences>,
) -> Library {
    let mut lib = Library::from_parts(db.clone(), clock(), EventBus::new(8), config)
        .with_library_paths(Arc::new(paths));
    if let Some(prefs) = prefs {
        lib = lib.with_add_preferences(Arc::new(Prefs(prefs)));
    }
    lib
}

fn user_prefs() -> UserAddPreferences {
    UserAddPreferences {
        movie_library_path_id: Some("lp-movie-user".to_owned()),
        series_library_path_id: Some("lp-series-user".to_owned()),
        quality_profile_id: Some(Uuid::from_u128(0x901)),
        monitored: Some(false),
        season_monitoring: Some("first".to_owned()),
        search_on_add: Some(false),
    }
}

#[tokio::test]
async fn explicit_franchise_preference_default_and_candidate_layers_win_in_order() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let qp_explicit = Uuid::from_u128(0x900);
        let qp_pref = Uuid::from_u128(0x901);
        let qp_any = Uuid::from_u128(0x902);
        let rows = [
            format!(
                "INSERT INTO quality_profiles (id, name, inserted_at, updated_at) \
                 VALUES ('{qp_explicit}', 'Explicit', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO quality_profiles (id, name, inserted_at, updated_at) \
                 VALUES ('{qp_pref}', 'Preferred', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO quality_profiles (id, name, inserted_at, updated_at) \
                 VALUES ('{qp_any}', 'Any', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
                 VALUES ('{}', 'media.default_quality_profile_id', '{qp_any}', 'media', '{TS}', '{TS}')",
                Uuid::from_u128(0x903)
            ),
        ];
        execute_all(db, &rows.iter().map(String::as_str).collect::<Vec<_>>()).await;
        let paths = || {
            Paths::new(vec![
                lp("lp-mixed-first", "/mixed/first", "mixed", true),
                lp("lp-movie-default", "/movies/default", "movies", true),
                lp("lp-movie-user", "/movies/user", "movies", true),
                lp("lp-series-user", "/tv/user", "series", true),
                lp("lp-series-default", "/tv/default", "series", true),
                lp("lp-disabled", "/movies/disabled", "movies", true),
            ])
            .with_defaults("lp-movie-default", "lp-series-default")
            .disabled("lp-disabled")
        };
        let config = config(db, &[]).await;
        let lib = library(db, &config, paths(), Some(user_prefs()));
        let user = Some(Uuid::from_u128(0x1000));

        // Explicit overrides win over every layer.
        let explicit = lib
            .resolve_add_defaults(
                user,
                "movie",
                AddDefaultsOptions {
                    library_path_id: Some("lp-movie-default".to_owned()),
                    franchise_library_id: Some("lp-movie-user".to_owned()),
                    quality_profile_id: Some(qp_explicit),
                    monitored: Some(true),
                    season_monitoring: Some("future".to_owned()),
                    search_on_add: Some(true),
                },
            )
            .await;
        assert_eq!(
            explicit,
            AddDefaults {
                library_path_id: Some("lp-movie-default".to_owned()),
                quality_profile_id: Some(qp_explicit),
                monitored: true,
                season_monitoring: "future".to_owned(),
                search_on_add: true,
            }
        );

        // A movie's franchise library wins over the user preference.
        let franchise = lib
            .resolve_add_defaults(
                user,
                "movie",
                AddDefaultsOptions {
                    franchise_library_id: Some("lp-movie-user".to_owned()),
                    ..AddDefaultsOptions::default()
                },
            )
            .await;
        assert_eq!(franchise.library_path_id, Some("lp-movie-user".to_owned()));
        assert_eq!(franchise.quality_profile_id, Some(qp_pref));
        assert!(!franchise.monitored);
        assert_eq!(franchise.season_monitoring, "first");
        assert!(!franchise.search_on_add);

        // An invalid explicit library falls through to the preference.
        let invalid = lib
            .resolve_add_defaults(
                user,
                "movie",
                AddDefaultsOptions {
                    library_path_id: Some("missing".to_owned()),
                    ..AddDefaultsOptions::default()
                },
            )
            .await;
        assert_eq!(invalid.library_path_id, Some("lp-movie-user".to_owned()));
        let series = lib
            .resolve_add_defaults(user, "tv_show", AddDefaultsOptions::default())
            .await;
        assert_eq!(series.library_path_id, Some("lp-series-user".to_owned()));

        // A disabled library is skipped: the user preferred one is enabled,
        // but with no preference the default library wins over candidates.
        let no_prefs = library(db, &config, paths(), None);
        let defaulted = no_prefs
            .resolve_add_defaults(user, "movie", AddDefaultsOptions::default())
            .await;
        assert_eq!(
            defaulted.library_path_id,
            Some("lp-movie-default".to_owned())
        );
        assert_eq!(defaulted.quality_profile_id, Some(qp_any));
        assert!(defaulted.monitored, "MONITOR_BY_DEFAULT defaults true");
        assert_eq!(defaulted.season_monitoring, "all");
        assert!(defaulted.search_on_add);
        let series_default = no_prefs
            .resolve_add_defaults(user, "tv_show", AddDefaultsOptions::default())
            .await;
        assert_eq!(
            series_default.library_path_id,
            Some("lp-series-default".to_owned())
        );

        // Without a default, the first compatible monitored library wins.
        let no_defaults = Paths::new(vec![
            lp("lp-incompatible", "/tv/only", "series", true),
            lp("lp-unmonitored", "/movies/unmonitored", "movies", false),
            lp("runtime::lp-runtime", "/movies/runtime", "movies", true),
            lp("lp-compatible", "/movies/compatible", "movies", true),
        ]);
        let first = library(db, &config, no_defaults, None);
        let resolved = first
            .resolve_add_defaults(user, "movie", AddDefaultsOptions::default())
            .await;
        assert_eq!(resolved.library_path_id, Some("lp-compatible".to_owned()));
    }
}

#[tokio::test]
async fn instance_settings_supply_monitoring_and_search_defaults() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let paths = || Paths::new(vec![lp("lp-movies", "/movies", "movies", true)]);
        let config = config(
            db,
            &[
                ("MONITOR_BY_DEFAULT", "false"),
                ("DEFAULT_SEASON_MONITORING", "first"),
                ("AUTO_SEARCH_ON_ADD", "false"),
            ],
        )
        .await;
        let lib = library(db, &config, paths(), None);
        let resolved = lib
            .resolve_add_defaults(None, "movie", AddDefaultsOptions::default())
            .await;
        assert!(!resolved.monitored);
        assert_eq!(resolved.season_monitoring, "first");
        assert!(!resolved.search_on_add);
        assert_eq!(resolved.monitor_new_seasons(), "none");

        assert_eq!(
            AddDefaults {
                library_path_id: None,
                quality_profile_id: None,
                monitored: true,
                season_monitoring: "future".to_owned(),
                search_on_add: true,
            }
            .monitor_new_seasons(),
            "future"
        );
        assert_eq!(
            AddDefaults {
                library_path_id: None,
                quality_profile_id: None,
                monitored: true,
                season_monitoring: "none".to_owned(),
                search_on_add: true,
            }
            .monitor_new_seasons(),
            "none"
        );
    }
}

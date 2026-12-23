//! The `LibraryPaths` service: library paths stored in `library_paths`,
//! merged with the read-only ones the environment and YAML declare.
//!
//! Ports `Mydia.Settings.LibraryPaths`, the `LibraryPath.changeset/2`
//! validations (with their messages), `RuntimeConfig.get_runtime_library_paths/0`
//! and the admin page's directory checks and default-flag handling
//! (`AdminLibraryPathsLive.Index`).

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use mydia_config::{Config, ConfigHandle};
use mydia_core::clock::Clock;
use mydia_db::types::{DbUuid, JsonMap, UtcSeconds};
use mydia_db::{Db, DbError};
use mydia_events::{Audience, Event, EventBus};
use mydia_http::AppState;
use mydia_library::Library;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, ConnectionTrait, DatabaseTransaction,
    EntityTrait as _, IntoActiveModel as _, PaginatorTrait as _, QueryFilter as _, Set, SqlErr,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::SettingsError;
use crate::entities::library_paths;

/// The id prefix of a library path declared in the environment or YAML
/// (`RuntimeConfig.build_runtime_id(:library_path, path)`).
pub const RUNTIME_ID_PREFIX: &str = "runtime::library_path::";

/// `LibraryPath` `@path_types`.
const TYPES: &[&str] = &["movies", "series", "mixed"];
/// `LibraryPath.movie_library_types/0`: library types that can serve a
/// movies add target.
pub const MOVIE_LIBRARY_TYPES: &[&str] = &["movies", "mixed"];
/// `LibraryPath.series_library_types/0`: library types that can serve a
/// series add target.
pub const SERIES_LIBRARY_TYPES: &[&str] = &["series", "mixed"];
/// Types the config schema still accepts and downgrades to an unmonitored
/// mixed library (`Schema.coerce_removed_library_types/1`).
const REMOVED_TYPES: &[&str] = &["music", "books", "adult"];
/// `LibraryPath` `@tv_metadata_sources`.
const TV_METADATA_SOURCES: &[&str] = &["tvdb", "tmdb"];
/// `MediaCategory.all/0`, the keys `category_paths` may use.
const CATEGORIES: &[&str] = &[
    "movie",
    "anime_movie",
    "cartoon_movie",
    "tv_show",
    "anime_series",
    "cartoon_series",
];
const MIN_SCAN_INTERVAL: i32 = 900;
const MAX_NAME_LENGTH: usize = 60;
/// Files sampled when a library's path changes.
const FILE_SAMPLE: usize = 10;

const CANNOT_EDIT: &str = "Cannot edit environment-configured libraries";
const CANNOT_DELETE: &str = "Cannot delete environment-configured libraries";
const INCOMPATIBLE: &str = "Library type cannot serve as default for that kind";

/// A library path was created, changed or deleted. Everyone may see it.
#[derive(Debug, Clone, Serialize)]
pub struct LibraryPathsChanged {}

impl Event for LibraryPathsChanged {
    const TOPIC: &'static str = "settings.library_paths_changed";

    fn audience(&self) -> Audience {
        Audience::Everyone
    }
}

/// The media kind a library is the default download target for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum DefaultKind {
    Movies,
    Series,
}

impl DefaultKind {
    /// Library types that can serve this kind (`@movie_library_types`,
    /// `@series_library_types`).
    fn serves(self, library_type: &str) -> bool {
        match self {
            DefaultKind::Movies => matches!(library_type, "movies" | "mixed"),
            DefaultKind::Series => matches!(library_type, "series" | "mixed"),
        }
    }

    fn column(self) -> library_paths::Column {
        match self {
            DefaultKind::Movies => library_paths::Column::DefaultForMovies,
            DefaultKind::Series => library_paths::Column::DefaultForSeries,
        }
    }
}

/// Fields to set on a library path. `None` leaves a field unchanged (on
/// create: Elixir's default); for `name` and `scan_interval`, `Some(None)`
/// (JSON `null`) clears it. A blank `name` is stored as `NULL`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[schema(as = LibraryPathInput)]
#[allow(
    clippy::option_option,
    reason = "a PATCH body tells an absent field from a null one"
)]
pub struct LibraryPathInput {
    pub path: Option<String>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>, nullable)]
    pub name: Option<Option<String>>,
    /// `movies`, `series` or `mixed`.
    pub r#type: Option<String>,
    pub monitored: Option<bool>,
    /// Seconds between automatic scans (at least 900), or `null` for none.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<i32>, nullable)]
    pub scan_interval: Option<Option<i32>>,
    /// Category (`MediaCategory`) to folder relative to the library path.
    pub category_paths: Option<BTreeMap<String, String>>,
    pub auto_organize: Option<bool>,
    pub auto_import: Option<bool>,
    pub write_nfo: Option<bool>,
    pub auto_rename: Option<bool>,
    /// `tvdb` or `tmdb`.
    pub tv_metadata_source: Option<String>,
    /// `true` makes this the movies default, clearing it from any other
    /// library; `false` clears it.
    pub default_for_movies: Option<bool>,
    pub default_for_series: Option<bool>,
}

/// A present JSON field, `null` included: `Some(None)` for `null`.
#[allow(
    clippy::option_option,
    reason = "a PATCH body tells an absent field from a null one"
)]
fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

/// A library path as the admin page and library listings show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryPath)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the flags are the `library_paths` table's columns"
)]
pub struct LibraryPathView {
    /// A UUID, or `runtime::library_path::<path>` for one the environment or
    /// YAML declares.
    pub id: String,
    pub path: String,
    pub name: Option<String>,
    /// `name`, else the path's last segment (`LibraryPath.display_name/1`).
    pub display_name: String,
    pub r#type: String,
    pub monitored: bool,
    pub scan_interval: Option<i32>,
    pub last_scan_at: Option<DateTime<Utc>>,
    pub last_scan_status: Option<String>,
    pub last_scan_error: Option<String>,
    pub quality_profile_id: Option<Uuid>,
    /// Elixir synced this row from the environment at startup.
    pub from_env: bool,
    pub category_paths: BTreeMap<String, String>,
    pub auto_organize: bool,
    pub auto_import: bool,
    pub auto_rename: bool,
    pub write_nfo: bool,
    pub tv_metadata_source: String,
    pub default_for_movies: bool,
    pub default_for_series: bool,
    /// Declared in the environment or YAML (or synced from it): cannot be
    /// edited or deleted here.
    pub read_only: bool,
    pub inserted_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

impl From<library_paths::Model> for LibraryPathView {
    fn from(m: library_paths::Model) -> Self {
        Self {
            id: m.id.0.to_string(),
            display_name: display_name(&m.path, m.name.as_deref()),
            path: m.path,
            name: m.name,
            r#type: m.r#type,
            monitored: m.monitored.unwrap_or(true),
            scan_interval: m.scan_interval,
            last_scan_at: m.last_scan_at.map(UtcSeconds::get),
            last_scan_status: m.last_scan_status,
            last_scan_error: m.last_scan_error,
            quality_profile_id: m.quality_profile_id.map(|u| u.0),
            from_env: m.from_env,
            category_paths: category_map(m.category_paths.as_ref()),
            auto_organize: m.auto_organize.unwrap_or(false),
            auto_import: m.auto_import.unwrap_or(false),
            auto_rename: m.auto_rename.unwrap_or(true),
            write_nfo: m.write_nfo,
            tv_metadata_source: m.tv_metadata_source,
            default_for_movies: m.default_for_movies,
            default_for_series: m.default_for_series,
            read_only: m.from_env,
            inserted_at: Some(m.inserted_at.get()),
            updated_at: Some(m.updated_at.get()),
        }
    }
}

/// A library as the media listings' filter offers it to any signed-in user:
/// no path, scan state or settings (`MediaLive.Index.assign_library_options/2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct LibraryPathOption {
    pub id: Uuid,
    /// `LibraryPath.display_names/1`: the display name, with the path
    /// appended when two options would otherwise share it.
    pub label: String,
    pub r#type: String,
}

/// A library path as stored: `/` separators on every OS (`s3://` paths are
/// kept as typed).
fn stored_path(path: &str) -> String {
    if path.starts_with("s3://") {
        path.to_owned()
    } else {
        mydia_core::paths::to_stored(Path::new(path))
    }
}

/// `LibraryPath.display_name/1`: the name, else the folder name, else the path.
fn display_name(path: &str, name: Option<&str>) -> String {
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        return name.to_owned();
    }
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
        .to_owned()
}

fn category_map(stored: Option<&JsonMap>) -> BTreeMap<String, String> {
    let Some(Value::Object(map)) = stored.map(|m| &m.0) else {
        return BTreeMap::new();
    };
    map.iter()
        .map(|(k, v)| {
            let v = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            (k.clone(), v)
        })
        .collect()
}

/// A runtime path the environment or YAML declares, after the config
/// schema's casts (`Schema.library_path_changeset/2`).
struct RuntimeEntry {
    path: String,
    name: Option<String>,
    r#type: String,
    monitored: bool,
    scan_interval: Option<i32>,
    auto_organize: bool,
}

impl RuntimeEntry {
    fn view(self) -> LibraryPathView {
        LibraryPathView {
            id: format!("{RUNTIME_ID_PREFIX}{}", self.path),
            display_name: display_name(&self.path, self.name.as_deref()),
            path: self.path,
            name: self.name,
            r#type: self.r#type,
            monitored: self.monitored,
            scan_interval: self.scan_interval,
            last_scan_at: None,
            last_scan_status: None,
            last_scan_error: None,
            quality_profile_id: None,
            // `map_to_library_path/1` keeps the defaults for the rest, except
            // `media.movies_auto_organize` / `media.tv_auto_organize` on the
            // `MOVIES_PATH` / `TV_PATH` entries (`RuntimeConfig.get_runtime_library_paths/0`).
            from_env: false,
            category_paths: BTreeMap::new(),
            auto_organize: self.auto_organize,
            auto_import: false,
            auto_rename: true,
            write_nfo: false,
            tv_metadata_source: "tvdb".to_owned(),
            default_for_movies: false,
            default_for_series: false,
            read_only: true,
            inserted_at: None,
            updated_at: None,
        }
    }
}

/// One raw entry before the schema casts: `(path, name, type, monitored,
/// scan_interval)`, each as given.
#[derive(Default)]
struct RawEntry {
    path: Option<String>,
    name: Option<String>,
    r#type: Option<String>,
    monitored: Option<bool>,
    scan_interval: Option<i64>,
}

impl RawEntry {
    /// Validates and casts like `Schema.library_path_changeset/2`: `path` and
    /// `type` required, removed types become unmonitored `mixed`, a scan
    /// interval below 900 is raised to 900 and a name over 60 characters is
    /// truncated. Elixir refuses to boot on an invalid entry; here it is
    /// skipped with a warning.
    fn cast(self, source: &str) -> Option<RuntimeEntry> {
        let (Some(path), Some(kind)) = (self.path, self.r#type) else {
            tracing::warn!("Ignoring library path from {source}: path and type are required");
            return None;
        };
        let (kind, monitored) = if TYPES.contains(&kind.as_str()) {
            (kind, self.monitored.unwrap_or(true))
        } else if REMOVED_TYPES.contains(&kind.as_str()) {
            tracing::warn!(
                "Library path {path:?} is configured as type {kind:?}, which Mydia no longer \
                 supports. It is being treated as an unmonitored mixed library and will not be \
                 scanned."
            );
            ("mixed".to_owned(), false)
        } else {
            tracing::warn!("Ignoring library path {path:?} from {source}: type is invalid");
            return None;
        };
        let scan_interval = self.scan_interval.map(|s| {
            if s < i64::from(MIN_SCAN_INTERVAL) {
                tracing::warn!(
                    "Library path scan_interval of {s}s is below the {MIN_SCAN_INTERVAL}s \
                     minimum; using {MIN_SCAN_INTERVAL}s"
                );
            }
            i32::try_from(s.max(i64::from(MIN_SCAN_INTERVAL))).unwrap_or(i32::MAX)
        });
        let name = self.name.map(|n| {
            if n.chars().count() > MAX_NAME_LENGTH {
                tracing::warn!(
                    "Library name is longer than {MAX_NAME_LENGTH} characters and was truncated"
                );
                n.chars().take(MAX_NAME_LENGTH).collect()
            } else {
                n
            }
        });
        Some(RuntimeEntry {
            path: stored_path(&path),
            name,
            r#type: kind,
            monitored,
            scan_interval,
            auto_organize: false,
        })
    }
}

/// YAML `library_paths` entries (keys case-insensitive, values cast like
/// Ecto: strings, booleans or `"true"`/`"false"`, integers or numeric
/// strings).
fn yaml_entries(config: &Config) -> Vec<RawEntry> {
    let Some(Value::Array(items)) = config.yaml_raw("library_paths") else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|item| match item {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .map(|map| {
            let get = |key: &str| {
                map.iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(key))
                    .map(|(_, v)| v)
            };
            let string = |key: &str| match get(key) {
                Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
                _ => None,
            };
            RawEntry {
                path: string("path"),
                name: string("name"),
                r#type: string("type"),
                monitored: match get("monitored") {
                    Some(Value::Bool(b)) => Some(*b),
                    Some(Value::String(s)) => parse_bool(s),
                    _ => None,
                },
                scan_interval: match get("scan_interval") {
                    Some(Value::Number(n)) => n.as_i64(),
                    Some(Value::String(s)) => s.trim().parse().ok(),
                    _ => None,
                },
            }
        })
        .collect()
}

/// `Loader.load_library_paths_env/0`: every `LIBRARY_PATH_<N>_PATH` names
/// an index `N`, read with its `_NAME`, `_TYPE`, `_MONITORED` and
/// `_SCAN_INTERVAL`. Empty and unparseable values are left out, as
/// `put_if_present/4` does. Elixir also reads `_AUTO_ORGANIZE`,
/// `_CATEGORY_PATHS` and `_DEFAULT_FOR_{MOVIES,SERIES}`, but its config
/// schema and `RuntimeConfig.map_to_library_path/1` drop them before the
/// listing, so they are not read here. Indices are in variable-name order.
fn env_entries(config: &Config) -> Vec<RawEntry> {
    let env = config.env_with_prefix("LIBRARY_PATH_");
    let mut indices: Vec<&str> = env
        .keys()
        .filter_map(|k| k.strip_prefix("LIBRARY_PATH_"))
        .filter_map(|rest| rest.strip_suffix("_PATH"))
        .collect();
    indices.sort_unstable();
    indices.dedup();
    indices
        .into_iter()
        .map(|index| {
            let var = |suffix: &str| {
                env.get(&format!("LIBRARY_PATH_{index}_{suffix}"))
                    .filter(|v| !v.is_empty())
            };
            RawEntry {
                path: var("PATH").cloned(),
                name: var("NAME").cloned(),
                r#type: var("TYPE").cloned(),
                monitored: var("MONITORED").and_then(|v| parse_bool(v)),
                scan_interval: var("SCAN_INTERVAL").and_then(|v| v.parse().ok()),
            }
        })
        .filter(|e| {
            e.path.is_some()
                || e.name.is_some()
                || e.r#type.is_some()
                || e.monitored.is_some()
                || e.scan_interval.is_some()
        })
        .collect()
}

/// `Loader.parse_boolean/1`.
fn parse_bool(raw: &str) -> Option<bool> {
    match raw {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// `RuntimeConfig.get_runtime_library_paths/0`: YAML then env entries, with
/// `media.tv_path` and `media.movies_path` put in front (TV first) when no
/// entry has their path. Each legacy path carries its
/// `media.movies_auto_organize` / `media.tv_auto_organize` flag.
fn runtime_paths(config: &Config) -> Vec<LibraryPathView> {
    let mut paths: Vec<LibraryPathView> = yaml_entries(config)
        .into_iter()
        .filter_map(|e| e.cast("YAML"))
        .chain(
            env_entries(config)
                .into_iter()
                .filter_map(|e| e.cast("the environment")),
        )
        .map(RuntimeEntry::view)
        .collect();
    for (def, organize, kind) in [
        (
            &mydia_library::settings::MOVIES_PATH,
            &mydia_library::settings::MOVIES_AUTO_ORGANIZE,
            "movies",
        ),
        (
            &mydia_library::settings::TV_PATH,
            &mydia_library::settings::TV_AUTO_ORGANIZE,
            "series",
        ),
    ] {
        let Some(Value::String(path)) = config.typed(def) else {
            continue;
        };
        let path = stored_path(&path);
        if path.is_empty() || paths.iter().any(|p| p.path == path) {
            continue;
        }
        let entry = RuntimeEntry {
            path,
            name: None,
            r#type: kind.to_owned(),
            monitored: true,
            scan_interval: None,
            auto_organize: matches!(config.typed(organize), Some(Value::Bool(true))),
        };
        paths.insert(0, entry.view());
    }
    paths
}

/// A library path looked up by id.
enum Found {
    Row(Box<library_paths::Model>),
    /// Declared in the environment or YAML, or a row synced from there.
    ReadOnly,
}

/// The values a save would store, built from the row (or Elixir's
/// defaults) and the input.
#[allow(
    clippy::struct_excessive_bools,
    reason = "the flags are the `library_paths` table's columns"
)]
struct Draft {
    path: Option<String>,
    name: Option<String>,
    r#type: Option<String>,
    monitored: bool,
    scan_interval: Option<i32>,
    category_paths: Option<BTreeMap<String, String>>,
    auto_organize: bool,
    auto_import: bool,
    write_nfo: bool,
    auto_rename: bool,
    tv_metadata_source: String,
    default_for_movies: bool,
    default_for_series: bool,
    /// Defaults requested by the input that the row does not have yet; set
    /// with [`LibraryPaths::set_default`]'s logic after the save, as the
    /// admin page does.
    new_defaults: Vec<DefaultKind>,
}

impl Draft {
    /// The stored row's values, or Elixir's schema defaults.
    fn new(row: Option<&library_paths::Model>) -> Self {
        match row {
            Some(r) => Draft {
                path: Some(r.path.clone()),
                name: r.name.clone(),
                r#type: Some(r.r#type.clone()),
                monitored: r.monitored.unwrap_or(true),
                scan_interval: r.scan_interval,
                category_paths: Some(category_map(r.category_paths.as_ref())),
                auto_organize: r.auto_organize.unwrap_or(false),
                auto_import: r.auto_import.unwrap_or(false),
                write_nfo: r.write_nfo,
                auto_rename: r.auto_rename.unwrap_or(true),
                tv_metadata_source: r.tv_metadata_source.clone(),
                default_for_movies: r.default_for_movies,
                default_for_series: r.default_for_series,
                new_defaults: Vec::new(),
            },
            None => Draft {
                path: None,
                name: None,
                r#type: None,
                monitored: true,
                scan_interval: None,
                category_paths: Some(BTreeMap::new()),
                auto_organize: false,
                auto_import: false,
                write_nfo: false,
                auto_rename: true,
                tv_metadata_source: "tvdb".to_owned(),
                default_for_movies: false,
                default_for_series: false,
                new_defaults: Vec::new(),
            },
        }
    }

    /// Ecto's casts (blank strings are nil; an unknown enum value is
    /// "is invalid") and the plain fields. Fields with validations of their
    /// own (`name`, `scan_interval`, `category_paths`) are applied by
    /// [`LibraryPaths::validate`] in Elixir's order.
    fn cast(&mut self, input: &LibraryPathInput) -> Result<(), SettingsError> {
        let blank_to_none = |s: &String| (!s.trim().is_empty()).then(|| s.clone());
        if let Some(path) = &input.path {
            self.path = blank_to_none(path).map(|p| stored_path(&p));
        }
        if let Some(kind) = &input.r#type {
            match blank_to_none(kind) {
                None => self.r#type = None,
                Some(k) if TYPES.contains(&k.as_str()) => self.r#type = Some(k),
                Some(_) => return Err(SettingsError::invalid("type", "is invalid")),
            }
        }
        if let Some(source) = &input.tv_metadata_source {
            if !TV_METADATA_SOURCES.contains(&source.as_str()) {
                return Err(SettingsError::invalid("tv_metadata_source", "is invalid"));
            }
            self.tv_metadata_source.clone_from(source);
        }
        if let Some(monitored) = input.monitored {
            self.monitored = monitored;
        }
        for (value, field) in [
            (input.auto_organize, &mut self.auto_organize),
            (input.auto_import, &mut self.auto_import),
            (input.write_nfo, &mut self.write_nfo),
            (input.auto_rename, &mut self.auto_rename),
        ] {
            if let Some(v) = value {
                *field = v;
            }
        }
        // The page sets a new default after the save (strip_new_default_flags,
        // apply_default_flags); clearing one is an ordinary change.
        for (requested, kind) in [
            (input.default_for_movies, DefaultKind::Movies),
            (input.default_for_series, DefaultKind::Series),
        ] {
            let current = match kind {
                DefaultKind::Movies => &mut self.default_for_movies,
                DefaultKind::Series => &mut self.default_for_series,
            };
            match requested {
                Some(true) if !*current => self.new_defaults.push(kind),
                Some(v) => *current = v,
                None => {}
            }
        }
        Ok(())
    }
}

/// The outcome of syncing the config's runtime library paths to rows
/// (`LibraryPathSync.sync_from_runtime_config/0`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LibraryPathSyncStats {
    /// Runtime paths upserted (created or refreshed) into `library_paths`.
    pub synced: usize,
    /// Previously env-sourced rows disabled because their path left the config.
    pub disabled: usize,
}

/// Library paths: stored rows merged with the environment's and YAML's.
/// Cheap to clone.
#[derive(Clone)]
pub struct LibraryPaths {
    db: Db,
    config: ConfigHandle,
    events: EventBus,
    clock: Arc<dyn Clock>,
}

impl LibraryPaths {
    pub fn new(db: Db, config: ConfigHandle, events: EventBus, clock: Arc<dyn Clock>) -> Self {
        Self {
            db,
            config,
            events,
            clock,
        }
    }

    /// The service over the server's shared state.
    pub fn from_state(state: &AppState) -> Self {
        Self::new(
            state.db.clone(),
            state.config.clone(),
            state.events.clone(),
            state.clock.clone(),
        )
    }

    /// Built over the config, so that a backend the environment or YAML
    /// declares counts as known.
    fn library(&self) -> Library {
        Library::from_parts(
            self.db.clone(),
            self.clock.clone(),
            self.events.clone(),
            &self.config,
        )
    }

    /// Enabled rows (monitored first, then by path), then the environment's
    /// and YAML's paths that no row has (`list_library_paths/1`).
    pub async fn list(&self) -> Result<Vec<LibraryPathView>, SettingsError> {
        let mut rows = library_paths::Entity::find()
            .filter(library_paths::Column::Disabled.eq(false))
            .all(self.db.conn())
            .await?;
        // In Rust, not SQL: both backends then order `NULL` monitored (as
        // its default, true) and paths (bytewise) the same way.
        rows.sort_by(|a, b| {
            b.monitored
                .unwrap_or(true)
                .cmp(&a.monitored.unwrap_or(true))
                .then_with(|| a.path.cmp(&b.path))
        });
        let stored: HashSet<String> = rows.iter().map(|r| r.path.clone()).collect();
        let mut out: Vec<LibraryPathView> = rows.into_iter().map(LibraryPathView::from).collect();
        out.extend(
            runtime_paths(&self.config.current())
                .into_iter()
                .filter(|p| !stored.contains(&p.path)),
        );
        Ok(out)
    }

    /// The listing's stored libraries (runtime entries have no id a media
    /// file can reference, so Elixir leaves them out too), labelled for a
    /// filter.
    pub async fn options(&self) -> Result<Vec<LibraryPathOption>, SettingsError> {
        let stored: Vec<LibraryPathView> = self
            .list()
            .await?
            .into_iter()
            .filter(|p| !p.id.starts_with(RUNTIME_ID_PREFIX))
            .collect();
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for p in &stored {
            *counts.entry(p.display_name.as_str()).or_default() += 1;
        }
        Ok(stored
            .iter()
            .filter_map(|p| {
                let id = Uuid::parse_str(&p.id).ok()?;
                let label = if counts.get(p.display_name.as_str()).copied() > Some(1) {
                    format!("{} ({})", p.display_name, p.path)
                } else {
                    p.display_name.clone()
                };
                Some(LibraryPathOption {
                    id,
                    label,
                    r#type: p.r#type.clone(),
                })
            })
            .collect())
    }

    /// One library by id: a stored row (disabled ones too) or a declared
    /// path (`get_library_path!/1`). `None` when no library has the id.
    pub async fn get(&self, id: &str) -> Result<Option<LibraryPathView>, SettingsError> {
        if let Some(path) = id.strip_prefix(RUNTIME_ID_PREFIX) {
            return Ok(runtime_paths(&self.config.current())
                .into_iter()
                .find(|p| p.path == path));
        }
        let Ok(id) = Uuid::parse_str(id) else {
            return Ok(None);
        };
        Ok(library_paths::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .map(LibraryPathView::from))
    }

    /// `default_library_for/1`: the enabled library flagged as the default
    /// target for `movies` or `series`.
    pub async fn default_for(&self, kind: &str) -> Result<Option<LibraryPathView>, SettingsError> {
        let picks = |p: &LibraryPathView| match kind {
            "movies" => p.default_for_movies,
            "series" => p.default_for_series,
            _ => false,
        };
        Ok(self.list().await?.into_iter().find(|p| picks(p)))
    }

    /// Whether the stored row `id` is disabled (declared paths are never
    /// disabled; a malformed or missing id is not).
    pub async fn is_disabled(&self, id: &str) -> Result<bool, SettingsError> {
        let Ok(uuid) = Uuid::parse_str(id) else {
            return Ok(false);
        };
        Ok(library_paths::Entity::find_by_id(DbUuid(uuid))
            .one(self.db.conn())
            .await?
            .is_some_and(|row| row.disabled))
    }

    /// `LibraryPathDirectory::category_paths`: the stored library's
    /// `category_paths` map, empty for a runtime or unknown library.
    pub async fn category_paths(
        &self,
        id: &str,
    ) -> Result<BTreeMap<String, String>, SettingsError> {
        Ok(self
            .get(id)
            .await?
            .map(|p| p.category_paths)
            .unwrap_or_default())
    }

    /// `LibraryPath.display_name/1` for one library id, `None` when unknown.
    pub async fn display_name(&self, id: &str) -> Result<Option<String>, SettingsError> {
        Ok(self.get(id).await?.map(|p| p.display_name))
    }

    /// `LibraryPathSync.sync_from_runtime_config/0`: upserts the library
    /// paths the configuration declares (YAML, `LIBRARY_PATH_<N>_*`,
    /// `MOVIES_PATH`, `TV_PATH`) into `library_paths` as `from_env` rows,
    /// then disables `from_env` rows whose path left the configuration.
    /// Idempotent; an unset `name`/`scan_interval` leaves the stored value
    /// alone. No event: Elixir writes through the changeset only.
    pub async fn sync_from_runtime_config(&self) -> Result<LibraryPathSyncStats, SettingsError> {
        let config = self.config.current();
        let runtime = runtime_paths(&config);
        let current: HashSet<&str> = runtime.iter().map(|p| p.path.as_str()).collect();
        let mut synced = 0;
        for view in &runtime {
            match self.upsert_runtime_path(view).await {
                Ok(()) => synced += 1,
                Err(error) => tracing::warn!(
                    path = %view.path,
                    %error,
                    "Failed to sync library path from config"
                ),
            }
        }
        let disabled = self.disable_removed_env_paths(&current).await?;
        Ok(LibraryPathSyncStats { synced, disabled })
    }

    async fn upsert_runtime_path(&self, view: &LibraryPathView) -> Result<(), SettingsError> {
        if let Some(rest) = view.path.strip_prefix("s3://") {
            let name = rest.split('/').next().unwrap_or_default();
            if name.is_empty() {
                return Err(SettingsError::invalid(
                    "path",
                    "must look like s3://<backend>/<prefix>",
                ));
            }
            if !self.library().storage_backend_exists(name).await? {
                return Err(SettingsError::invalid(
                    "path",
                    format!("unknown storage backend {name}"),
                ));
            }
        }
        let existing = library_paths::Entity::find()
            .filter(library_paths::Column::Path.eq(&view.path))
            .one(self.db.conn())
            .await?;
        let now = UtcSeconds::new(self.clock.now());
        match existing {
            None => {
                library_paths::ActiveModel {
                    id: Set(DbUuid(Uuid::new_v4())),
                    path: Set(view.path.clone()),
                    name: Set(view.name.clone()),
                    r#type: Set(view.r#type.clone()),
                    monitored: Set(Some(view.monitored)),
                    scan_interval: Set(view.scan_interval),
                    last_scan_at: Set(None),
                    last_scan_status: Set(None),
                    last_scan_error: Set(None),
                    quality_profile_id: Set(None),
                    updated_by_id: Set(None),
                    inserted_at: Set(now),
                    updated_at: Set(now),
                    from_env: Set(true),
                    disabled: Set(false),
                    category_paths: Set(Some(JsonMap(Value::Object(serde_json::Map::new())))),
                    // `upsert_library_path/1` never sets `auto_organize`: a new
                    // row takes the schema default, whatever
                    // `MOVIES_AUTO_ORGANIZE`/`TV_AUTO_ORGANIZE` say.
                    auto_organize: Set(Some(false)),
                    auto_import: Set(Some(false)),
                    write_nfo: Set(false),
                    auto_rename: Set(Some(true)),
                    tv_metadata_source: Set("tvdb".to_owned()),
                    default_for_movies: Set(false),
                    default_for_series: Set(false),
                }
                .insert(self.db.conn())
                .await?;
            }
            Some(row) => {
                let mut model: library_paths::ActiveModel = row.into();
                model.r#type = Set(view.r#type.clone());
                model.monitored = Set(Some(view.monitored));
                model.quality_profile_id = Set(None);
                model.from_env = Set(true);
                model.disabled = Set(false);
                if let Some(interval) = view.scan_interval {
                    model.scan_interval = Set(Some(interval));
                }
                if let Some(name) = &view.name {
                    model.name = Set(Some(name.clone()));
                }
                // `auto_organize` is not part of the synced attrs: the stored
                // row's value (an admin's choice) wins.
                model.updated_at = Set(now);
                model.update(self.db.conn()).await?;
            }
        }
        Ok(())
    }

    async fn disable_removed_env_paths(
        &self,
        current: &HashSet<&str>,
    ) -> Result<usize, SettingsError> {
        let rows = library_paths::Entity::find()
            .filter(library_paths::Column::FromEnv.eq(true))
            .filter(library_paths::Column::Disabled.eq(false))
            .all(self.db.conn())
            .await?;
        let now = UtcSeconds::new(self.clock.now());
        let mut disabled = 0;
        for row in rows {
            if current.contains(row.path.as_str()) {
                continue;
            }
            tracing::info!(
                path = %row.path,
                "Disabled library path removed from env config"
            );
            let mut model: library_paths::ActiveModel = row.into();
            model.disabled = Set(true);
            model.updated_at = Set(now);
            model.update(self.db.conn()).await?;
            disabled += 1;
        }
        Ok(disabled)
    }

    /// The stored path of each row in `ids`, disabled ones included.
    pub async fn roots(&self, ids: &[Uuid]) -> Result<Vec<(Uuid, String)>, SettingsError> {
        roots_on(self.db.conn(), ids).await
    }

    /// [`LibraryPaths::roots`] inside the caller's transaction.
    pub async fn roots_in(
        &self,
        txn: &DatabaseTransaction,
        ids: &[Uuid],
    ) -> Result<Vec<(Uuid, String)>, SettingsError> {
        roots_on(txn, ids).await
    }

    /// The id and stored path of every row, disabled ones included.
    pub async fn all_roots(&self) -> Result<Vec<(Uuid, String)>, SettingsError> {
        Ok(library_paths::Entity::find()
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(|r| (r.id.0, r.path))
            .collect())
    }

    /// Writes a scan's state on a stored row (Elixir `LibraryScanner`'s
    /// `Settings.update_library_path/2` calls): `last_scan_status`,
    /// `last_scan_error`, `last_scan_at` when given, and `updated_at`. No
    /// event: Elixir's scanner writes through the changeset only.
    pub async fn record_scan(
        &self,
        id: Uuid,
        status: &str,
        error: Option<String>,
        at: Option<DateTime<Utc>>,
    ) -> Result<(), SettingsError> {
        let Some(row) = library_paths::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
        else {
            return Ok(());
        };
        let mut model: library_paths::ActiveModel = row.into();
        model.last_scan_status = Set(Some(status.to_owned()));
        model.last_scan_error = Set(error);
        if let Some(at) = at {
            model.last_scan_at = Set(Some(UtcSeconds::new(at)));
        }
        model.updated_at = Set(UtcSeconds::new(self.clock.now()));
        model.update(self.db.conn()).await?;
        Ok(())
    }

    /// Whether a `library_paths` row has this id.
    pub async fn exists(&self, id: Uuid) -> Result<bool, SettingsError> {
        library_path_exists(&self.db, id).await
    }

    /// Validates and stores a new library path, then sets the defaults it
    /// asks for.
    pub async fn create(&self, input: LibraryPathInput) -> Result<LibraryPathView, SettingsError> {
        let draft = self.validate(None, &input).await?;
        self.before_save(None, &draft).await?;
        let now = UtcSeconds::new(self.clock.now());
        let id = Uuid::new_v4();
        let model = library_paths::ActiveModel {
            id: Set(DbUuid(id)),
            inserted_at: Set(now),
            from_env: Set(false),
            disabled: Set(false),
            last_scan_at: Set(None),
            last_scan_status: Set(None),
            last_scan_error: Set(None),
            quality_profile_id: Set(None),
            updated_by_id: Set(None),
            ..draft_model(&draft, now)
        };
        let new_defaults = draft.new_defaults.clone();
        let saved = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let mut saved = model.insert(txn).await?;
                    for kind in new_defaults {
                        saved = make_default(txn, saved, kind, now).await?;
                    }
                    Ok(saved)
                })
            })
            .await
            .map_err(unique_violation)?;
        self.changed();
        Ok(saved.into())
    }

    /// Validates and applies `input` to a stored library path. A new path
    /// must already hold the library's files (a sample of up to 10 is
    /// checked). Environment-declared paths are refused.
    pub async fn update(
        &self,
        id: &str,
        input: LibraryPathInput,
    ) -> Result<LibraryPathView, SettingsError> {
        let Found::Row(row) = self.find(id).await? else {
            return Err(SettingsError::invalid("", CANNOT_EDIT));
        };
        let draft = self.validate(Some(&row), &input).await?;
        let new_path = draft.path.clone().unwrap_or_default();
        let path_changed = new_path != row.path;
        if path_changed && !new_path.starts_with("s3://") {
            let (checked, found) = self
                .library()
                .files_reachable_under(row.id.0, Path::new(&new_path), FILE_SAMPLE)
                .await?;
            if found < checked {
                tracing::warn!(
                    library_path_id = %row.id.0,
                    files_checked = checked,
                    files_found = found,
                    "Library path validation failed"
                );
                return Err(SettingsError::invalid(
                    "path",
                    format!(
                        "Files not accessible at new location. Checked {checked} files, {found} \
                         found. Ensure files have been moved to the new location before \
                         updating the path."
                    ),
                ));
            }
        }
        self.before_save(Some(&row), &draft).await?;
        let now = UtcSeconds::new(self.clock.now());
        let model = library_paths::ActiveModel {
            id: sea_orm::ActiveValue::Unchanged(row.id),
            ..draft_model(&draft, now)
        };
        let new_defaults = draft.new_defaults.clone();
        let saved = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let mut saved = model.update(txn).await?;
                    for kind in new_defaults {
                        saved = make_default(txn, saved, kind, now).await?;
                    }
                    Ok(saved)
                })
            })
            .await
            .map_err(unique_violation)?;
        if path_changed {
            tracing::info!(
                library_path_id = %row.id.0,
                old_path = %row.path,
                new_path = %saved.path,
                "Library path updated"
            );
        }
        self.changed();
        Ok(saved.into())
    }

    /// Deletes a stored library path. Its files go with it and media items
    /// lose their library (the foreign keys' `ON DELETE` actions).
    pub async fn delete(&self, id: &str) -> Result<(), SettingsError> {
        let Found::Row(row) = self.find(id).await? else {
            return Err(SettingsError::invalid("", CANNOT_DELETE));
        };
        library_paths::Entity::delete_by_id(row.id)
            .exec(self.db.conn())
            .await?;
        self.changed();
        Ok(())
    }

    /// Makes the library the default download target for `kind`, clearing
    /// the flag from whichever library has it, in one transaction.
    pub async fn set_default(
        &self,
        id: &str,
        kind: DefaultKind,
    ) -> Result<LibraryPathView, SettingsError> {
        let Found::Row(row) = self.find(id).await? else {
            return Err(SettingsError::invalid("", CANNOT_EDIT));
        };
        if !kind.serves(&row.r#type) {
            return Err(SettingsError::invalid("", INCOMPATIBLE));
        }
        let now = UtcSeconds::new(self.clock.now());
        let saved = self
            .db
            .write_txn(move |txn| Box::pin(make_default(txn, *row, kind, now)))
            .await
            .map_err(unique_violation)?;
        self.changed();
        Ok(saved.into())
    }

    async fn find(&self, id: &str) -> Result<Found, SettingsError> {
        if let Some(path) = id.strip_prefix(RUNTIME_ID_PREFIX) {
            let declared = runtime_paths(&self.config.current())
                .iter()
                .any(|p| p.path == path);
            return if declared {
                Ok(Found::ReadOnly)
            } else {
                Err(SettingsError::LibraryPathNotFound)
            };
        }
        let id = Uuid::parse_str(id).map_err(|_| SettingsError::LibraryPathNotFound)?;
        let row = library_paths::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(SettingsError::LibraryPathNotFound)?;
        Ok(if row.from_env {
            Found::ReadOnly
        } else {
            Found::Row(Box::new(row))
        })
    }

    /// `LibraryPath.changeset/2` (first error, in Elixir's order), then the
    /// admin page's checks: the directory, and that requested defaults suit
    /// the type. `row` is the stored row on update.
    async fn validate(
        &self,
        row: Option<&library_paths::Model>,
        input: &LibraryPathInput,
    ) -> Result<Draft, SettingsError> {
        let mut d = Draft::new(row);
        d.cast(input)?;

        // validate_required([:path, :type])
        let Some(path) = d.path.clone() else {
            return Err(SettingsError::invalid("path", "can't be blank"));
        };
        let Some(kind) = d.r#type.clone() else {
            return Err(SettingsError::invalid("type", "can't be blank"));
        };
        // validate_storage_path
        if let Some(rest) = path.strip_prefix("s3://") {
            let name = rest.split('/').next().unwrap_or_default();
            if name.is_empty() {
                return Err(SettingsError::invalid(
                    "path",
                    "must look like s3://<backend>/<prefix>",
                ));
            }
            if !self.library().storage_backend_exists(name).await? {
                return Err(SettingsError::invalid(
                    "path",
                    format!("unknown storage backend {name}"),
                ));
            }
        }
        // normalize_name, validate_length(:name, max: 60)
        if let Some(name) = &input.name {
            d.name = name
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned);
            if d.name
                .as_deref()
                .is_some_and(|n| n.chars().count() > MAX_NAME_LENGTH)
            {
                return Err(SettingsError::invalid(
                    "name",
                    format!("should be at most {MAX_NAME_LENGTH} character(s)"),
                ));
            }
        }
        // validate_number(:scan_interval, greater_than_or_equal_to: 900)
        if let Some(interval) = input.scan_interval {
            if interval.is_some_and(|i| i < MIN_SCAN_INTERVAL) {
                return Err(SettingsError::invalid(
                    "scan_interval",
                    format!("must be greater than or equal to {MIN_SCAN_INTERVAL}"),
                ));
            }
            d.scan_interval = interval;
        }
        // validate_category_paths
        if let Some(paths) = &input.category_paths {
            let invalid: Vec<&str> = paths
                .keys()
                .map(String::as_str)
                .filter(|k| !CATEGORIES.contains(k))
                .collect();
            if !invalid.is_empty() {
                return Err(SettingsError::invalid(
                    "category_paths",
                    format!("contains invalid category keys: {}", invalid.join(", ")),
                ));
            }
            d.category_paths = Some(paths.clone());
        }
        // validate_default_flag_types (flags the row keeps)
        for (flag, kind_label, kind_enum) in [
            (d.default_for_movies, "movies", DefaultKind::Movies),
            (d.default_for_series, "series", DefaultKind::Series),
        ] {
            if flag && !kind_enum.serves(&kind) {
                return Err(SettingsError::invalid(
                    &format!("default_for_{kind_label}"),
                    format!("cannot be the default {kind_label} library for a {kind} library"),
                ));
            }
        }
        // The page's directory check, on the path the save would store.
        check_directory(&path).await?;
        Ok(d)
    }

    /// The checks Elixir reaches only at the save, after the directory check
    /// and (on update) the file sample: `unique_constraint(:path)` (a
    /// pre-check here; a racing insert still maps through
    /// [`unique_violation`]), then a requested default the type cannot
    /// serve (Elixir saves first and then flashes this; checking before the
    /// save leaves nothing half-done).
    async fn before_save(
        &self,
        row: Option<&library_paths::Model>,
        d: &Draft,
    ) -> Result<(), SettingsError> {
        let path = d.path.clone().unwrap_or_default();
        let mut taken = library_paths::Entity::find().filter(library_paths::Column::Path.eq(&path));
        if let Some(r) = row {
            taken = taken.filter(library_paths::Column::Id.ne(r.id));
        }
        if taken.count(self.db.conn()).await? > 0 {
            return Err(SettingsError::invalid("path", "has already been taken"));
        }
        let kind = d.r#type.clone().unwrap_or_default();
        if d.new_defaults.iter().any(|k| !k.serves(&kind)) {
            return Err(SettingsError::invalid("", INCOMPATIBLE));
        }
        Ok(())
    }

    fn changed(&self) {
        self.events.publish(LibraryPathsChanged {});
    }
}

/// The stored path of each row in `ids`, disabled ones included.
async fn roots_on<C: ConnectionTrait>(
    conn: &C,
    ids: &[Uuid],
) -> Result<Vec<(Uuid, String)>, SettingsError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(library_paths::Entity::find()
        .filter(library_paths::Column::Id.is_in(ids.iter().copied().map(DbUuid)))
        .all(conn)
        .await?
        .into_iter()
        .map(|r| (r.id.0, r.path))
        .collect())
}

/// The fields a save writes, from a validated draft.
fn draft_model(d: &Draft, now: UtcSeconds) -> library_paths::ActiveModel {
    let category_paths = d.category_paths.as_ref().map(|m| {
        JsonMap(Value::Object(
            m.iter()
                .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                .collect(),
        ))
    });
    library_paths::ActiveModel {
        path: Set(d.path.clone().unwrap_or_default()),
        name: Set(d.name.clone()),
        r#type: Set(d.r#type.clone().unwrap_or_default()),
        monitored: Set(Some(d.monitored)),
        scan_interval: Set(d.scan_interval),
        category_paths: Set(category_paths),
        auto_organize: Set(Some(d.auto_organize)),
        auto_import: Set(Some(d.auto_import)),
        write_nfo: Set(d.write_nfo),
        auto_rename: Set(Some(d.auto_rename)),
        tv_metadata_source: Set(d.tv_metadata_source.clone()),
        default_for_movies: Set(d.default_for_movies),
        default_for_series: Set(d.default_for_series),
        updated_at: Set(now),
        ..Default::default()
    }
}

/// Clears `kind`'s flag from every other row and sets it on `row`
/// (`set_default_library/2`). Runs inside the caller's transaction.
async fn make_default<C: ConnectionTrait>(
    conn: &C,
    row: library_paths::Model,
    kind: DefaultKind,
    now: UtcSeconds,
) -> Result<library_paths::Model, DbError> {
    let column = kind.column();
    library_paths::Entity::update_many()
        .col_expr(column, Expr::value(false))
        .filter(column.eq(true))
        .filter(library_paths::Column::Id.ne(row.id))
        .exec(conn)
        .await?;
    let mut active = row.into_active_model();
    match kind {
        DefaultKind::Movies => active.default_for_movies = Set(true),
        DefaultKind::Series => active.default_for_series = Set(true),
    }
    active.updated_at = Set(now);
    Ok(active.update(conn).await?)
}

/// Unique index violations as Elixir's `unique_constraint` errors.
fn unique_violation(err: DbError) -> SettingsError {
    if let DbError::Query(db_err) = &err
        && let Some(SqlErr::UniqueConstraintViolation(message)) = db_err.sql_err()
    {
        for kind in ["movies", "series"] {
            if message.contains(&format!("default_for_{kind}")) {
                return SettingsError::invalid(
                    &format!("default_for_{kind}"),
                    format!("another library is already the default for {kind}"),
                );
            }
        }
        return SettingsError::invalid("path", "has already been taken");
    }
    err.into()
}

/// The admin page's `validate_directory/1`. An `s3://` path has no
/// directory; its backend was checked with the changeset (reaching the
/// bucket is not ported yet).
async fn check_directory(path: &str) -> Result<(), SettingsError> {
    if path.is_empty() {
        return Err(SettingsError::invalid("path", "path cannot be blank"));
    }
    if path.starts_with("s3://") {
        return Ok(());
    }
    // `File.exists?/1` is false on any error.
    let native = mydia_core::paths::to_native(path);
    let Ok(meta) = tokio::fs::metadata(&native).await else {
        return Err(SettingsError::invalid("path", "directory does not exist"));
    };
    if !meta.is_dir() {
        return Err(SettingsError::invalid("path", "path is not a directory"));
    }
    match tokio::fs::read_dir(&native).await {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(SettingsError::invalid(
            "path",
            "directory is not accessible (permission denied)",
        )),
        Err(e) => Err(SettingsError::invalid(
            "path",
            format!("cannot read directory: {e}"),
        )),
    }
}

/// Whether a `library_paths` row with this id exists.
pub async fn library_path_exists(db: &Db, id: Uuid) -> Result<bool, SettingsError> {
    let count = library_paths::Entity::find()
        .filter(library_paths::Column::Id.eq(DbUuid(id)))
        .count(db.conn())
        .await?;
    Ok(count > 0)
}

/// `Mydia.Settings.library_path_exists_as_type?/2`: whether an enabled
/// `library_paths` row with this id has one of `allowed_types` (see
/// [`MOVIE_LIBRARY_TYPES`] and [`SERIES_LIBRARY_TYPES`]). Disabled rows and
/// malformed ids do not match.
pub async fn library_path_exists_as_type(
    db: &Db,
    id: Uuid,
    allowed_types: &[&str],
) -> Result<bool, SettingsError> {
    let count = library_paths::Entity::find()
        .filter(library_paths::Column::Id.eq(DbUuid(id)))
        .filter(library_paths::Column::Type.is_in(allowed_types.iter().copied()))
        .filter(library_paths::Column::Disabled.eq(false))
        .count(db.conn())
        .await?;
    Ok(count > 0)
}

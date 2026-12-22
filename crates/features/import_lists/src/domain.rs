//! Domain types, validation rules, presets, and exponential backoff helpers
//! ported from `Mydia.ImportLists`, `ImportList`, and `ImportListItem`.

use std::sync::LazyLock;

use chrono::{DateTime, Duration, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;

/// Valid `import_lists.type` values (`ImportList.valid_types/0`).
pub const VALID_TYPES: &[&str] = &[
    "tmdb_trending",
    "tmdb_popular",
    "tmdb_upcoming",
    "tmdb_now_playing",
    "tmdb_on_the_air",
    "tmdb_airing_today",
    "tmdb_list",
    "custom_url",
];

/// Valid `import_lists.media_type` values (`ImportList.valid_media_types/0`).
pub const VALID_MEDIA_TYPES: &[&str] = &["movie", "tv_show"];

/// Valid `import_lists.sync_interval` values in minutes (`ImportList.valid_sync_intervals/0`).
pub const VALID_SYNC_INTERVALS: &[i32] = &[60, 360, 720, 1440];

/// Default sync interval in minutes (6 hours).
pub const DEFAULT_SYNC_INTERVAL: i32 = 360;

/// Valid `import_list_items.status` values (`ImportListItem.valid_statuses/0`).
pub const VALID_ITEM_STATUSES: &[&str] = &["pending", "added", "failed"];

const MOVIE_ONLY_TYPES: &[&str] = &["tmdb_upcoming", "tmdb_now_playing"];
const TV_ONLY_TYPES: &[&str] = &["tmdb_on_the_air", "tmdb_airing_today"];

/// Maximum exponential backoff delay (24 hours in seconds).
pub const MAX_BACKOFF_SECONDS: i64 = 24 * 60 * 60;
/// Exponent cap (`2^32` minutes already exceeds 24 hours).
pub const MAX_BACKOFF_EXPONENT: u32 = 32;

#[expect(clippy::expect_used, reason = "valid static regex literal")]
static DIGITS_ONLY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+$").expect("digits regex"));

#[expect(clippy::expect_used, reason = "valid static regex literal")]
static TMDB_LIST_PATH_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"/list/(\d+)").expect("tmdb list id regex"));

/// Media types allowed for an import list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImportListMediaType {
    Movie,
    TvShow,
}

impl ImportListMediaType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::TvShow => "tv_show",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "movie" => Some(Self::Movie),
            "tv_show" => Some(Self::TvShow),
            _ => None,
        }
    }
}

/// Stored status of an `import_list_items` row (`pending`, `added`, `failed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ImportListItemStatus {
    Pending,
    Added,
    Failed,
}

impl ImportListItemStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Added => "added",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "pending" => Some(Self::Pending),
            "added" => Some(Self::Added),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Effective status shown to an operator (`ImportListItem.effective_status/1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EffectiveItemStatus {
    Pending,
    InLibrary,
    Failed,
}

impl EffectiveItemStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InLibrary => "in_library",
            Self::Failed => "failed",
        }
    }

    /// Computes effective status from `in_library` and stored `status`.
    pub fn compute(in_library: bool, stored_status: &str) -> Self {
        if in_library {
            Self::InLibrary
        } else if stored_status == "failed" {
            Self::Failed
        } else {
            Self::Pending
        }
    }
}

/// Filter parameter for item list queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatusFilter {
    All,
    ToAdd,
    Pending,
    InLibrary,
    Failed,
}

impl ItemStatusFilter {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "all" => Some(Self::All),
            "to_add" => Some(Self::ToAdd),
            "pending" => Some(Self::Pending),
            "in_library" => Some(Self::InLibrary),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Preset import list definition (`Mydia.ImportLists.@presets`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PresetDefinition {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub list_type: String,
    pub media_type: ImportListMediaType,
    pub description: String,
}

/// Returns all 8 built-in TMDB preset list definitions.
pub fn available_presets() -> Vec<PresetDefinition> {
    vec![
        PresetDefinition {
            id: "tmdb_trending_movies".to_owned(),
            name: "TMDB Trending Movies".to_owned(),
            list_type: "tmdb_trending".to_owned(),
            media_type: ImportListMediaType::Movie,
            description: "Movies trending on TMDB this week".to_owned(),
        },
        PresetDefinition {
            id: "tmdb_popular_movies".to_owned(),
            name: "TMDB Popular Movies".to_owned(),
            list_type: "tmdb_popular".to_owned(),
            media_type: ImportListMediaType::Movie,
            description: "Most popular movies on TMDB".to_owned(),
        },
        PresetDefinition {
            id: "tmdb_upcoming_movies".to_owned(),
            name: "TMDB Upcoming Movies".to_owned(),
            list_type: "tmdb_upcoming".to_owned(),
            media_type: ImportListMediaType::Movie,
            description: "Upcoming movie releases".to_owned(),
        },
        PresetDefinition {
            id: "tmdb_now_playing_movies".to_owned(),
            name: "TMDB Now Playing".to_owned(),
            list_type: "tmdb_now_playing".to_owned(),
            media_type: ImportListMediaType::Movie,
            description: "Movies currently in theaters".to_owned(),
        },
        PresetDefinition {
            id: "tmdb_trending_tv".to_owned(),
            name: "TMDB Trending TV Shows".to_owned(),
            list_type: "tmdb_trending".to_owned(),
            media_type: ImportListMediaType::TvShow,
            description: "TV shows trending on TMDB this week".to_owned(),
        },
        PresetDefinition {
            id: "tmdb_popular_tv".to_owned(),
            name: "TMDB Popular TV Shows".to_owned(),
            list_type: "tmdb_popular".to_owned(),
            media_type: ImportListMediaType::TvShow,
            description: "Most popular TV shows on TMDB".to_owned(),
        },
        PresetDefinition {
            id: "tmdb_on_the_air".to_owned(),
            name: "TMDB On The Air".to_owned(),
            list_type: "tmdb_on_the_air".to_owned(),
            media_type: ImportListMediaType::TvShow,
            description: "TV shows currently airing".to_owned(),
        },
        PresetDefinition {
            id: "tmdb_airing_today".to_owned(),
            name: "TMDB Airing Today".to_owned(),
            list_type: "tmdb_airing_today".to_owned(),
            media_type: ImportListMediaType::TvShow,
            description: "TV shows airing today".to_owned(),
        },
    ]
}

/// Returns true if `list_type` is recognized.
pub fn is_valid_type(list_type: &str) -> bool {
    VALID_TYPES.contains(&list_type)
}

/// Returns true if `list_type` requires a `list_url` configuration.
pub fn requires_config(list_type: &str) -> bool {
    matches!(list_type, "tmdb_list" | "custom_url")
}

/// Returns the compatible media types for `list_type`.
pub fn compatible_media_types(list_type: &str) -> &'static [&'static str] {
    if MOVIE_ONLY_TYPES.contains(&list_type) {
        &["movie"]
    } else if TV_ONLY_TYPES.contains(&list_type) {
        &["tv_show"]
    } else {
        VALID_MEDIA_TYPES
    }
}

/// Returns true if `media_type` is valid for `list_type`.
pub fn supports_media_type(list_type: &str, media_type: &str) -> bool {
    compatible_media_types(list_type).contains(&media_type)
}

/// Human-readable label for `list_type` (`ImportList.type_label/1`).
pub fn type_label(list_type: &str) -> &'static str {
    match list_type {
        "tmdb_trending" => "TMDB Trending",
        "tmdb_popular" => "TMDB Popular",
        "tmdb_upcoming" => "TMDB Upcoming",
        "tmdb_now_playing" => "TMDB Now Playing",
        "tmdb_on_the_air" => "TMDB On The Air",
        "tmdb_airing_today" => "TMDB Airing Today",
        "tmdb_list" => "TMDB List",
        "custom_url" => "Custom URL",
        _ => "Unknown",
    }
}

/// Label for compatible media types in error messages.
pub fn compatible_media_types_label(list_type: &str) -> String {
    compatible_media_types(list_type)
        .iter()
        .map(|mt| match *mt {
            "movie" => "movies",
            "tv_show" => "TV shows",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(" or ")
}

/// Extracts a numeric TMDB list ID from either pure digits or a `themoviedb.org/list/<id>` URL.
pub fn extract_tmdb_list_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if DIGITS_ONLY.is_match(trimmed) {
        Some(trimmed.to_owned())
    } else if trimmed.contains("themoviedb.org/list/") {
        TMDB_LIST_PATH_ID
            .captures(trimmed)
            .and_then(|caps| caps.get(1))
            .map(|m| m.as_str().to_owned())
    } else {
        None
    }
}

/// Validates `list_url` format for URL/ID-backed list types.
pub fn validate_list_url_format(list_type: &str, list_url: &str) -> Result<(), String> {
    let trimmed = list_url.trim();
    if trimmed.is_empty() {
        return Err("list_url is required for this list type".to_owned());
    }
    match list_type {
        "custom_url" => {
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                Ok(())
            } else {
                Err("list_url must be a valid URL starting with http:// or https://".to_owned())
            }
        }
        "tmdb_list" => {
            if extract_tmdb_list_id(trimmed).is_some() {
                Ok(())
            } else {
                Err("list_url must be a TMDB list ID or URL".to_owned())
            }
        }
        _ => Ok(()),
    }
}

/// Reads `config["list_url"]` if present as a non-empty string.
pub fn config_list_url(config: Option<&Value>) -> Option<String> {
    config
        .and_then(Value::as_object)
        .and_then(|map| map.get("list_url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Reads `consecutive_failures` from `config` (`> 0`).
pub fn consecutive_failures(config: Option<&Value>) -> u32 {
    config
        .and_then(Value::as_object)
        .and_then(|map| map.get("consecutive_failures"))
        .and_then(Value::as_i64)
        .filter(|&n| n > 0)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0)
}

/// Reads `last_failed_at` (ISO-8601 / RFC-3339) from `config`.
pub fn last_failed_at(config: Option<&Value>) -> Option<DateTime<Utc>> {
    config
        .and_then(Value::as_object)
        .and_then(|map| map.get("last_failed_at"))
        .and_then(Value::as_str)
        .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
        .map(|dt| dt.with_timezone(&Utc))
}

/// Computes `min(interval_minutes * 60 * 2^(failures - 1), 86400)`.
pub fn backoff_delay_seconds(interval_minutes: i32, failures: u32) -> i64 {
    if failures == 0 || interval_minutes <= 0 {
        return 0;
    }
    let exponent = failures.saturating_sub(1).min(MAX_BACKOFF_EXPONENT);
    let base = i128::from(interval_minutes) * 60;
    let multiplier = 1_i128 << exponent;
    let delay = base.saturating_mul(multiplier);
    let capped = delay.min(i128::from(MAX_BACKOFF_SECONDS));
    i64::try_from(capped).unwrap_or(MAX_BACKOFF_SECONDS)
}

/// Clears `consecutive_failures` and `last_failed_at` from `config`.
pub fn clear_backoff_state(config: Option<&Value>) -> Value {
    let mut map = config
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(Map::new);
    map.remove("consecutive_failures");
    map.remove("last_failed_at");
    Value::Object(map)
}

/// Records an error attempt into `config` (`consecutive_failures`, `last_failed_at`).
pub fn record_backoff_failure(config: Option<&Value>, now: DateTime<Utc>) -> Value {
    let failures = consecutive_failures(config).saturating_add(1);
    let mut map = config
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(Map::new);
    map.insert(
        "consecutive_failures".to_owned(),
        Value::from(i64::from(failures)),
    );
    map.insert("last_failed_at".to_owned(), Value::from(now.to_rfc3339()));
    Value::Object(map)
}

/// Checks if an import list is due for sync at `now` (`ImportLists.sync_due?/1`).
pub fn sync_due(
    enabled: bool,
    sync_interval: i32,
    last_synced_at: Option<DateTime<Utc>>,
    config: Option<&Value>,
    now: DateTime<Utc>,
) -> bool {
    if !enabled {
        return false;
    }
    let failures = consecutive_failures(config);
    if failures > 0 {
        let Some(failed_at) = last_failed_at(config) else {
            return true;
        };
        let delay = Duration::seconds(backoff_delay_seconds(sync_interval, failures));
        return now >= failed_at + delay;
    }
    match last_synced_at {
        None => true,
        Some(last) => {
            let interval = Duration::seconds(i64::from(sync_interval) * 60);
            now >= last + interval
        }
    }
}

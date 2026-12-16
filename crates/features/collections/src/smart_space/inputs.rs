//! Everything the evaluator needs, gathered up front so it never touches the
//! database, the config or the clock (Elixir's `Mydia.SmartSpace.Inputs`
//! and `Mydia.SmartSpace.Cleanup`).
//!
//! `unit`, `mode` and `watched_by` stay strings as in Elixir: an unknown
//! value is not an error, it makes the evaluator skip the rule.

use chrono::{DateTime, NaiveDate, Utc};
use uuid::Uuid;

/// The evaluator's whole input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inputs {
    /// The global rule.
    pub global: Global,
    /// The resolved user ids of the `"selected"` policy.
    pub selected_user_ids: SelectedUsers,
    pub shows: Vec<Show>,
}

/// The `"selected"` policy's users: resolved ids, or `Misconfigured` when a
/// configured username does not resolve, in which case nothing is eligible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectedUsers {
    Ids(Vec<Uuid>),
    Misconfigured,
}

impl Default for SelectedUsers {
    fn default() -> Self {
        Self::Ids(Vec::new())
    }
}

/// The global Smart Space rule, as read from config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Global {
    pub enabled: bool,
    /// `"season"` or `"episode"`; anything else skips the rule.
    pub unit: String,
    pub grace_days: i64,
    /// `"all_started"`, `"any"` or `"selected"`; anything else yields nothing.
    pub watched_by: String,
}

/// One TV show. `override_rule` is `None` when the show inherits the global
/// rule; `watches` holds every watch record on its episodes, watched or not;
/// `in_flight_show` holds the whole show back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Show {
    pub media_item_id: Uuid,
    pub title: Option<String>,
    pub override_rule: Option<OverrideRule>,
    pub episodes: Vec<Episode>,
    pub keeps: Vec<KeepRef>,
    pub watches: Vec<Watch>,
    pub in_flight_show: bool,
}

impl Show {
    /// A show with no override, episodes, keeps or watches.
    pub fn new(media_item_id: Uuid) -> Self {
        Self {
            media_item_id,
            title: None,
            override_rule: None,
            episodes: Vec::new(),
            keeps: Vec::new(),
            watches: Vec::new(),
            in_flight_show: false,
        }
    }
}

/// One episode: its live files (including a multi-episode file linked to it
/// through `media_file_episodes`) and whether a download or import is in
/// flight for it. `air_date: None` counts as unaired. `monitored` defaults
/// to `true`, so a missing value keeps media.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Episode {
    pub id: Uuid,
    pub season_number: i32,
    pub episode_number: Option<i32>,
    pub air_date: Option<NaiveDate>,
    pub files: Vec<FileRef>,
    pub monitored: bool,
    pub in_flight: bool,
}

impl Episode {
    /// An unaired, monitored episode without files.
    pub fn new(id: Uuid, season_number: i32) -> Self {
        Self {
            id,
            season_number,
            episode_number: None,
            air_date: None,
            files: Vec::new(),
            monitored: true,
            in_flight: false,
        }
    }
}

/// One live media file: its id, its size, and every episode it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRef {
    pub id: Uuid,
    pub size: Option<i64>,
    pub episode_ids: Vec<Uuid>,
}

/// The level a keep applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepLevel {
    Show,
    Season,
    Episode,
}

/// A keep on a show, a season (`season_number` set) or an episode
/// (`episode_id` set). Any other combination holds the whole show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepRef {
    pub level: KeepLevel,
    pub season_number: Option<i32>,
    pub episode_id: Option<Uuid>,
}

/// A show's override: `mode` is `"off"` or `"custom"` (`"inherit"` is
/// tolerated; anything else skips the show). `unit` and `grace_days` apply
/// to `"custom"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverrideRule {
    pub mode: String,
    pub unit: Option<String>,
    pub grace_days: Option<i64>,
}

/// One user's playback record on one episode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    pub user_id: Uuid,
    pub episode_id: Uuid,
    pub watched: bool,
    pub last_watched_at: Option<DateTime<Utc>>,
}

/// The unit a rule or cleanup works on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Unit {
    Season,
    Episode,
}

/// One unit Smart Space may move to the trash, with the files it covers and
/// the moment it became eligible. `files` carries each file with the
/// episodes it covers; `file_ids` and `bytes` derive from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cleanup {
    pub media_item_id: Uuid,
    pub title: Option<String>,
    pub unit: Unit,
    pub season_number: i32,
    pub episode_ids: Vec<Uuid>,
    pub file_ids: Vec<Uuid>,
    pub files: Vec<FileRef>,
    pub bytes: i64,
    pub eligible_at: DateTime<Utc>,
}

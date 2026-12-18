//! The Library API's object, enum, input and scalar types
//! (`MydiaWeb.LibrarySchema.*Types`). Doc comments are the Elixir
//! descriptions verbatim; the SDL gate compares them.

use std::borrow::Cow;

use async_graphql::{
    ComplexObject, Enum, ID, InputObject, InputType, InputValueError, InputValueResult, Scalar,
    ScalarType, SimpleObject, Value, registry,
};
use chrono::{DateTime, Utc};
use mydia_graphql::{GqlDate, GqlDateTime};
use mydia_library::api_items::{ApiEpisode, ApiItem};
use mydia_library::listing::Status;

// ---------------------------------------------------------------------------
// Enums
// ---------------------------------------------------------------------------

/// Media content types
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum MediaType {
    /// A movie
    Movie,
    /// A TV show
    TvShow,
}

impl MediaType {
    pub fn as_str(self) -> &'static str {
        match self {
            MediaType::Movie => "movie",
            MediaType::TvShow => "tv_show",
        }
    }
}

/// Metadata providers the relay can answer from
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum MetadataProvider {
    /// TMDB
    Tmdb,
    /// TVDB
    Tvdb,
}

/// Whether a media item is available, arriving, or absent
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum AvailabilityState {
    /// No file and nothing downloading
    Missing,
    /// Some episodes present
    Partial,
    /// Fully present
    Downloaded,
    /// At least one download active
    Downloading,
    /// Not yet aired or released
    Upcoming,
}

/// Which downloads to return
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum DownloadFilter {
    /// Every download row
    All,
    /// Not yet imported and still moving
    Active,
    /// Finished in the client, not yet imported
    Completed,
    /// Imported into the library
    Imported,
    /// Failed in the client or during import
    Failed,
}

/// A download's current state
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum DownloadStatus {
    /// Waiting to start
    Queued,
    /// Handed to a client, no status yet
    Grabbing,
    /// Receiving data
    Downloading,
    /// Verifying, repairing, unpacking, or moving
    Checking,
    /// Manually paused
    Paused,
    /// Complete and uploading
    Seeding,
    /// Complete, not yet imported
    Completed,
    /// Imported into the library
    Imported,
    /// Terminal failure
    Failed,
    /// Gone from its client
    Missing,
    /// Unrecognised state
    Unknown,
}

/// Whether a download's client configuration still exists
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum ClientConfigState {
    /// Configured and enabled
    Present,
    /// Configured but disabled
    Disabled,
    /// No longer configured
    Removed,
    /// Not determined
    Unknown,
}

impl ClientConfigState {
    /// `Resolvers.Downloads.client_state/1`.
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some("present") => Self::Present,
            Some("disabled") => Self::Disabled,
            Some("removed") => Self::Removed,
            _ => Self::Unknown,
        }
    }
}

impl DownloadStatus {
    /// `Resolvers.Downloads.status/1`.
    pub fn parse(value: &str) -> Self {
        match value {
            "queued" => Self::Queued,
            "grabbing" => Self::Grabbing,
            "downloading" => Self::Downloading,
            "checking" => Self::Checking,
            "paused" => Self::Paused,
            "seeding" => Self::Seeding,
            "completed" => Self::Completed,
            "imported" => Self::Imported,
            "failed" => Self::Failed,
            "missing" => Self::Missing,
            _ => Self::Unknown,
        }
    }
}

/// What a library path holds
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum LibraryPathType {
    /// Movie library
    Movies,
    /// TV series library
    Series,
    /// Mixed content library
    Mixed,
}

impl SeasonMonitoring {
    pub fn as_str(self) -> &'static str {
        match self {
            SeasonMonitoring::All => "all",
            SeasonMonitoring::Future => "future",
            SeasonMonitoring::Latest => "latest",
            SeasonMonitoring::First => "first",
            SeasonMonitoring::None => "none",
        }
    }

    /// `Media.Add`'s `monitor_new_seasons`: `none` for FIRST/NONE, else `all`.
    pub fn monitor_new_seasons(self) -> &'static str {
        match self {
            SeasonMonitoring::First | SeasonMonitoring::None => "none",
            SeasonMonitoring::All | SeasonMonitoring::Future | SeasonMonitoring::Latest => "all",
        }
    }
}

impl LibraryPathType {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "movies" => Some(Self::Movies),
            "series" => Some(Self::Series),
            "mixed" => Some(Self::Mixed),
            _ => None,
        }
    }
}

/// Which of a show's episodes to monitor
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum EpisodeMonitoringPreset {
    /// Every episode
    All,
    /// Episodes without a file
    Missing,
    /// Episodes with a file
    Existing,
    /// Episodes that have not aired
    Future,
    /// No episodes
    None,
}

/// Which seasons of a newly added show to monitor
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum SeasonMonitoring {
    /// Every season
    All,
    /// Only episodes that have not aired
    Future,
    /// Only the latest season
    Latest,
    /// Only the first season
    First,
    /// No seasons
    None,
}

/// How serious an event is
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum Severity {
    /// Routine
    Info,
    /// Worth a look
    Warning,
    /// Something failed
    Error,
}

impl Severity {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "info" => Some(Self::Info),
            "warning" => Some(Self::Warning),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

/// Why a mutation could not do what it was asked
#[derive(Enum, Copy, Clone, Debug, PartialEq, Eq)]
pub enum UserErrorCode {
    /// The title is already in the library
    AlreadyInLibrary,
    /// An id names nothing
    NotFound,
    /// The arguments cannot be satisfied
    InvalidInput,
    /// The metadata relay could not provide the title
    MetadataUnavailable,
    /// A download client could not do what was asked
    ClientUnavailable,
}

// ---------------------------------------------------------------------------
// Scalars
// ---------------------------------------------------------------------------

/// Output-only JSON, written as stored.
#[derive(Debug, Clone, PartialEq)]
pub struct Json(pub serde_json::Value);

/// Arbitrary JSON, returned as stored
#[Scalar(name = "JSON")]
impl ScalarType for Json {
    fn parse(value: Value) -> InputValueResult<Self> {
        // Output only: no argument takes JSON.
        Err(InputValueError::expected_type(value))
    }

    fn to_value(&self) -> Value {
        Value::from_json(self.0.clone()).unwrap_or(Value::Null)
    }
}

// ---------------------------------------------------------------------------
// Reference types
// ---------------------------------------------------------------------------

/// A quality profile
#[derive(SimpleObject, Clone, Debug)]
pub struct QualityProfile {
    pub id: ID,
    pub name: String,
}

/// A library path Mydia scans
#[derive(SimpleObject, Clone, Debug)]
pub struct LibraryPath {
    pub id: ID,
    pub path: String,
    #[graphql(name = "type")]
    pub r#type: LibraryPathType,
}

/// Pagination info
#[derive(SimpleObject, Clone, Debug)]
pub struct PageInfo {
    pub has_next_page: bool,
    pub end_cursor: Option<String>,
}

// ---------------------------------------------------------------------------
// Media types
// ---------------------------------------------------------------------------

/// Whether a media item is available, arriving, or absent
#[derive(SimpleObject, Clone, Debug)]
pub struct AvailabilityStatus {
    pub state: AvailabilityState,
    pub monitored: bool,
    pub file_count: Option<i32>,
    pub downloaded: Option<i32>,
    pub total: Option<i32>,
}

/// One episode of a TV show
#[derive(SimpleObject, Clone, Debug)]
pub struct Episode {
    pub id: ID,
    pub season_number: i32,
    pub episode_number: i32,
    pub title: Option<String>,
    pub air_date: Option<GqlDate>,
    pub monitored: bool,
    /// Whether any untrashed, non-extra file covers this episode
    pub has_file: bool,
}

impl From<&ApiEpisode> for Episode {
    fn from(e: &ApiEpisode) -> Self {
        Episode {
            id: ID(e.id.to_string()),
            season_number: e.season_number,
            episode_number: e.episode_number,
            title: e.title.clone(),
            air_date: e.air_date.map(GqlDate),
            monitored: e.monitored,
            has_file: e.has_file,
        }
    }
}

/// A movie or TV show in the library
#[derive(SimpleObject, Clone, Debug)]
#[graphql(complex)]
pub struct MediaItem {
    pub id: ID,
    #[graphql(name = "type")]
    pub r#type: MediaType,
    pub title: String,
    pub year: Option<i32>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
    pub monitored: bool,
    pub quality_profile: Option<QualityProfile>,
    pub status: AvailabilityStatus,
    pub added_at: GqlDateTime,
    pub updated_at: GqlDateTime,
    #[graphql(skip)]
    pub all_episodes: Vec<ApiEpisode>,
}

#[ComplexObject]
impl MediaItem {
    // Filtered in memory: the item was loaded with its episodes. (A doc
    // comment would become a description, which Elixir's field has not.)
    #[graphql(name = "episodes")]
    async fn episodes(&self, season: Option<i32>) -> Vec<Episode> {
        self.all_episodes
            .iter()
            .filter(|e| season.is_none_or(|s| e.season_number == s))
            .map(Episode::from)
            .collect()
    }
}

/// Saturates a count into a GraphQL `Int`.
fn int(n: i64) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

impl MediaItem {
    /// `MediaItemView.item_map/2`: `changed_at` is the item's revision
    /// marker time, which `updatedAt` reports.
    pub fn new(item: &ApiItem, changed_at: DateTime<Utc>, profile: Option<QualityProfile>) -> Self {
        let state = match item.status.state {
            Status::Partial => AvailabilityState::Partial,
            Status::Downloaded => AvailabilityState::Downloaded,
            Status::Downloading => AvailabilityState::Downloading,
            Status::Upcoming => AvailabilityState::Upcoming,
            Status::Missing | Status::Tba => AvailabilityState::Missing,
        };
        MediaItem {
            id: ID(item.id.to_string()),
            r#type: if item.kind == "tv_show" {
                MediaType::TvShow
            } else {
                MediaType::Movie
            },
            title: item.title.clone(),
            year: item.year,
            tmdb_id: item.tmdb_id,
            tvdb_id: item.tvdb_id,
            imdb_id: item.imdb_id.clone(),
            monitored: item.monitored,
            quality_profile: profile,
            status: AvailabilityStatus {
                state,
                monitored: item.status.monitored,
                file_count: item.status.file_count.map(int),
                downloaded: item.status.downloaded.map(int),
                total: item.status.total.map(int),
            },
            added_at: GqlDateTime::secs(item.inserted_at),
            updated_at: GqlDateTime::usec(changed_at),
            all_episodes: item.episodes.clone(),
        }
    }
}

/// A metadata provider hit
#[derive(SimpleObject, Clone, Debug)]
pub struct LookupResult {
    pub provider: MetadataProvider,
    pub provider_id: String,
    #[graphql(name = "type")]
    pub r#type: MediaType,
    pub title: String,
    pub year: Option<i32>,
    pub overview: Option<String>,
    pub poster_url: Option<String>,
    pub imdb_id: Option<String>,
    /// The library item this hit corresponds to, if Mydia already has it
    pub in_library: Option<MediaItem>,
}

// ---------------------------------------------------------------------------
// Change feed
// ---------------------------------------------------------------------------

/// One media item change: a live item or a tombstone for a deleted one
#[derive(SimpleObject, Clone, Debug)]
pub struct MediaItemChange {
    pub media_item_id: ID,
    /// True when the item was deleted; mediaItem is then null
    pub deleted: bool,
    /// When this revision was recorded; equals mediaItem.updatedAt when live
    pub changed_at: GqlDateTime,
    pub media_item: Option<MediaItem>,
}

/// One change in a page
#[derive(SimpleObject, Clone, Debug)]
pub struct MediaItemChangeEdge {
    pub node: MediaItemChange,
    /// Opaque; pass the last edge's cursor as `after` for the next page
    pub cursor: String,
}

/// A page of media item changes, oldest revision first
#[derive(SimpleObject, Clone, Debug)]
pub struct MediaItemChangeConnection {
    pub edges: Vec<MediaItemChangeEdge>,
    pub page_info: PageInfo,
}

// ---------------------------------------------------------------------------
// Downloads
// ---------------------------------------------------------------------------

/// The download client a row belongs to
#[derive(SimpleObject, Clone, Debug)]
pub struct DownloadClient {
    pub name: String,
    /// Whether this client is still configured, disabled, or gone
    pub state: ClientConfigState,
}

/// The indexer a row was grabbed from
#[derive(SimpleObject, Clone, Debug)]
pub struct Indexer {
    pub name: String,
}

/// A download, with live status from its client
#[derive(SimpleObject, Clone, Debug)]
pub struct Download {
    pub id: ID,
    pub title: String,
    pub status: DownloadStatus,
    /// Percentage, 0 to 100
    pub progress: Option<f64>,
    /// Float because GraphQL Int is 32-bit
    pub size_bytes: Option<f64>,
    pub downloaded_bytes: Option<f64>,
    pub eta_seconds: Option<i32>,
    /// Null for a grab that has not reached a client yet
    pub download_client: Option<DownloadClient>,
    pub indexer: Option<Indexer>,
    pub error_message: Option<String>,
    pub import_failure_reason: Option<String>,
    pub import_failed_at: Option<GqlDateTime>,
    pub media_item: Option<MediaItem>,
    pub episode: Option<Episode>,
    pub added_at: GqlDateTime,
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

/// Something that happened in the library
#[derive(SimpleObject, Clone, Debug)]
pub struct Event {
    pub id: ID,
    #[graphql(name = "type")]
    pub r#type: String,
    /// When Mydia recorded it, to the second
    pub occurred_at: GqlDateTime,
    pub severity: Severity,
    pub resource_type: Option<String>,
    pub resource_id: Option<ID>,
    /// Type-specific details. Keys may change during beta.
    pub data: Json,
}

/// One event in a page
#[derive(SimpleObject, Clone, Debug)]
pub struct EventEdge {
    pub node: Event,
    pub cursor: String,
}

/// A page of events
#[derive(SimpleObject, Clone, Debug)]
pub struct EventConnection {
    pub edges: Vec<EventEdge>,
    pub page_info: PageInfo,
}

// ---------------------------------------------------------------------------
// Mutation inputs and payloads
// ---------------------------------------------------------------------------

/// An input field whose Elixir SDL declares a default value while an
/// omitted field must still flow through `Media.AddDefaults.resolve/3`.
///
/// async-graphql's `#[graphql(default_with = "...")]` substitutes the
/// default at parse time, which would mask `AddDefaults`: every omitted field
/// would look explicitly set to the SDL default (`monitored: true`,
/// `searchNow: false`, `seasonMonitoring: ALL`). Elixir's Absinthe applies
/// those defaults too, but the add path resolves defaults per field; keeping
/// the SDL contract while mapping an omitted field to `None` needs a wrapper
/// whose `parse` records omission and whose synthetic default still renders
/// as the SDL default value.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Omittable<T> {
    /// The field was omitted (async-graphql also assigns the synthetic
    /// [`schema_default`](Self::schema_default) here).
    #[default]
    Omitted,
    /// A schema default value, only used so SDL export prints the default;
    /// [`explicit`](Self::explicit) treats it as omitted.
    SchemaDefault(T),
    /// The caller sent an explicit `null`.
    Null,
    /// The caller sent a value.
    Value(T),
}

impl<T> Omittable<T> {
    /// A synthetic default that renders as `value` in the exported SDL but
    /// leaves the resolver seeing an omitted field.
    #[must_use]
    pub fn schema_default(value: T) -> Self {
        Self::SchemaDefault(value)
    }

    /// The explicit value the caller sent, if any. Both an omitted field and
    /// an explicit `null` return `None` so defaults resolution runs.
    #[must_use]
    pub fn explicit(self) -> Option<T> {
        match self {
            Self::Value(value) => Some(value),
            Self::Omitted | Self::SchemaDefault(_) | Self::Null => None,
        }
    }
}

impl<T: InputType> InputType for Omittable<T> {
    type RawValueType = T::RawValueType;

    fn type_name() -> Cow<'static, str> {
        T::type_name()
    }

    fn qualified_type_name() -> String {
        T::type_name().to_string()
    }

    fn create_type_info(registry: &mut registry::Registry) -> String {
        T::create_type_info(registry);
        T::type_name().to_string()
    }

    fn parse(value: Option<Value>) -> InputValueResult<Self> {
        match value {
            None => Ok(Self::Omitted),
            Some(Value::Null) => Ok(Self::Null),
            Some(value) => T::parse(Some(value))
                .map(Self::Value)
                .map_err(InputValueError::propagate),
        }
    }

    fn to_value(&self) -> Value {
        match self {
            Self::SchemaDefault(value) | Self::Value(value) => value.to_value(),
            Self::Omitted | Self::Null => Value::Null,
        }
    }

    fn as_raw_value(&self) -> Option<&Self::RawValueType> {
        match self {
            Self::SchemaDefault(value) | Self::Value(value) => value.as_raw_value(),
            Self::Omitted | Self::Null => None,
        }
    }
}

/// A movie to add
#[derive(InputObject, Clone, Debug)]
pub struct AddMovieInput {
    pub tmdb_id: i32,
    pub quality_profile_id: Option<ID>,
    pub library_path_id: Option<ID>,
    #[graphql(default_with = "Omittable::schema_default(true)")]
    pub monitored: Omittable<bool>,
    #[graphql(default_with = "Omittable::schema_default(false)")]
    pub search_now: Omittable<bool>,
}

/// A TV show to add. Give tvdbId or tmdbId; tvdbId wins when both are set.
#[derive(InputObject, Clone, Debug)]
pub struct AddTvShowInput {
    pub tvdb_id: Option<i32>,
    pub tmdb_id: Option<i32>,
    pub quality_profile_id: Option<ID>,
    pub library_path_id: Option<ID>,
    #[graphql(default_with = "Omittable::schema_default(true)")]
    pub monitored: Omittable<bool>,
    #[graphql(default_with = "Omittable::schema_default(SeasonMonitoring::All)")]
    pub season_monitoring: Omittable<SeasonMonitoring>,
    #[graphql(default_with = "Omittable::schema_default(false)")]
    pub search_now: Omittable<bool>,
}

/// A media item to remove
#[derive(InputObject, Clone, Debug)]
pub struct RemoveMediaItemInput {
    pub id: ID,
    /// Also delete the item's files from disk, and its folder with everything still in it (artwork, NFOs, subtitles) when the folder holds no other media
    #[graphql(default_with = "Some(false)")]
    pub delete_files: Option<bool>,
}

/// An expected failure, tied to the argument that caused it when there is one
#[derive(SimpleObject, Clone, Debug)]
pub struct UserError {
    /// Path to the argument, as sent
    pub field: Option<Vec<String>>,
    pub code: UserErrorCode,
    pub message: String,
}

impl UserError {
    pub fn new(code: UserErrorCode, message: impl Into<String>, field: &[&str]) -> Self {
        UserError {
            field: (!field.is_empty()).then(|| field.iter().map(|f| (*f).to_owned()).collect()),
            code,
            message: message.into(),
        }
    }

    /// `UserError.not_found/2`.
    pub fn not_found(thing: &str, field: &[&str]) -> Self {
        Self::new(
            UserErrorCode::NotFound,
            format!("No {thing} has that id"),
            field,
        )
    }

    /// `UserError.cast_id/2`'s refusal.
    pub fn invalid_id(field: &[&str]) -> Self {
        Self::new(UserErrorCode::InvalidInput, "Not a valid id", field)
    }
}

/// The media item a mutation changed
#[derive(SimpleObject, Clone, Debug)]
pub struct MediaItemPayload {
    pub media_item: Option<MediaItem>,
    pub user_errors: Vec<UserError>,
}

/// The episode a mutation changed
#[derive(SimpleObject, Clone, Debug)]
pub struct EpisodePayload {
    pub episode: Option<Episode>,
    pub user_errors: Vec<UserError>,
}

/// The media item an add created, or the one already in the library
#[derive(SimpleObject, Clone, Debug)]
pub struct AddMediaPayload {
    pub media_item: Option<MediaItem>,
    pub user_errors: Vec<UserError>,
}

/// The id of the media item a remove deleted
#[derive(SimpleObject, Clone, Debug)]
pub struct RemoveMediaItemPayload {
    pub removed_id: Option<ID>,
    /// Files that could not be removed from disk. 0 when deleteFiles was false.
    pub files_not_deleted: Option<i32>,
    pub user_errors: Vec<UserError>,
}

/// Whether a search job was queued
#[derive(SimpleObject, Clone, Debug)]
pub struct SearchPayload {
    /// True when the job was inserted, including a repeat merged by the worker
    pub queued: bool,
    pub user_errors: Vec<UserError>,
}

/// The id of the download a mutation removed from the queue
#[derive(SimpleObject, Clone, Debug)]
pub struct RemoveDownloadPayload {
    pub removed_id: Option<ID>,
    pub user_errors: Vec<UserError>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_status_and_client_state_map_like_elixir() {
        for (raw, expected) in [
            ("queued", DownloadStatus::Queued),
            ("grabbing", DownloadStatus::Grabbing),
            ("downloading", DownloadStatus::Downloading),
            ("checking", DownloadStatus::Checking),
            ("paused", DownloadStatus::Paused),
            ("seeding", DownloadStatus::Seeding),
            ("completed", DownloadStatus::Completed),
            ("imported", DownloadStatus::Imported),
            ("failed", DownloadStatus::Failed),
            ("missing", DownloadStatus::Missing),
            ("unknown", DownloadStatus::Unknown),
            ("something-new", DownloadStatus::Unknown),
        ] {
            assert_eq!(DownloadStatus::parse(raw), expected, "{raw}");
        }
        for (raw, expected) in [
            (Some("present"), ClientConfigState::Present),
            (Some("disabled"), ClientConfigState::Disabled),
            (Some("removed"), ClientConfigState::Removed),
            (None, ClientConfigState::Unknown),
            (Some("other"), ClientConfigState::Unknown),
        ] {
            assert_eq!(ClientConfigState::parse(raw), expected, "{raw:?}");
        }
    }
}

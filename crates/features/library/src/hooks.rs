//! Hooks other slices implement for the library. The library depends on no
//! slice: each hook's slice registers it in the kernel `Services` registry
//! (`services.insert::<dyn Hook>(Arc)`), and the library looks it up per
//! request. Without a hook, the library answers as each trait states.
//!
//! - `downloads` implements [`DownloadActivity`].
//! - `streaming` implements [`WatchState`] and [`MediaPreferences`].
//! - `subtitles` implements [`SubtitleTracks`].
//! - `collections` implements [`FavoriteState`], [`SearchExtras`],
//!   [`SectionExclusions`] and [`EpisodeKeeps`].
//! - `metadata` implements [`CuratedLists`], [`Recommendations`] and
//!   [`MetadataLookup`].
//! - `settings`, which owns `library_paths`, implements
//!   [`LibraryPathDirectory`].
//!
//! The player GraphQL types call the batch methods through `DataLoader`s
//! kept in the request context, so a page of items costs one call per hook.

use std::collections::{BTreeMap, HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use mydia_core::auth::{Principal, Restrictions};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use crate::files::PlayableFile;
use crate::filter::ItemPredicate;
use crate::scan::OutstandingCandidate;
use crate::search::{Normalized, SearchSection};

/// Items and episodes with an active download (Elixir's
/// `download_active?/1`: `completed_at IS NULL AND error_message IS NULL`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveDownloads {
    /// Of the asked media item ids, those with an active download.
    pub items: HashSet<Uuid>,
    /// Every episode with an active download. Not narrowed to the asked
    /// items' episodes (the downloads slice cannot read `episodes`); callers
    /// intersect with the episodes they hold.
    pub episodes: HashSet<Uuid>,
}

/// Download state the library needs, provided by the `downloads` slice.
#[async_trait]
pub trait DownloadActivity: Send + Sync {
    /// Active downloads for the listing's availability status.
    async fn active(&self, media_item_ids: &[Uuid]) -> Result<ActiveDownloads, String>;

    /// Of `episode_ids`, those with a download still in flight (Elixir's
    /// `Downloads.Queries.in_flight/1`): `imported_at`, `error_message`,
    /// `removal_requested_at` and `client_removed_at` all NULL, and either
    /// `import_failed_at` NULL or `import_next_retry_at` set. For the
    /// calendar.
    async fn in_flight_episodes(&self, episode_ids: &[Uuid]) -> Result<HashSet<Uuid>, String>;

    /// Of `media_item_ids`, those with a download in flight by the same
    /// rule as [`DownloadActivity::in_flight_episodes`], matched on
    /// `downloads.media_item_id`. For the calendar's movies.
    async fn in_flight_items(&self, media_item_ids: &[Uuid]) -> Result<HashSet<Uuid>, String>;

    /// Of `episode_ids`, those with an occupying download (Elixir's
    /// `Download.occupying/1`): `imported_at` and `error_message` NULL, and
    /// either `import_failed_at` NULL or `import_next_retry_at` set.
    /// `removal_requested_at` and `client_removed_at` are ignored, so a
    /// download queued for removal still occupies. For the batch auto search.
    async fn occupying_episodes(&self, episode_ids: &[Uuid]) -> Result<HashSet<Uuid>, String>;

    /// Of `media_item_ids`, those with an occupying download by the same
    /// rule as [`DownloadActivity::occupying_episodes`], matched on
    /// `downloads.media_item_id`. For the batch auto search's movies.
    async fn occupying_items(&self, media_item_ids: &[Uuid]) -> Result<HashSet<Uuid>, String>;

    /// Whether any download row (in any state) is attached to
    /// `media_item_id` or one of `episode_ids` (`Deletion.in_use?/2`'s
    /// downloads query). Without an override no download references an item.
    async fn references_item(
        &self,
        _media_item_id: Uuid,
        _episode_ids: &[Uuid],
    ) -> Result<bool, String> {
        Ok(false)
    }

    /// The ids of the downloads whose `media_item_id` is `media_item_id`, in
    /// any state (`LibraryMove.Enqueue.import_pending?/1`). Without an
    /// override there are none.
    async fn item_downloads(&self, _media_item_id: Uuid) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }

    /// The client torrents of the downloads attached to a media item or its
    /// episodes (`Deletion.client_torrents/1`): `download_client` and
    /// `download_client_id` where both are set. Read before the delete
    /// transaction, since deleting the item cascades its download rows away.
    /// Without an override there are no download rows.
    async fn client_torrents(
        &self,
        _media_item_id: Uuid,
        _episode_ids: &[Uuid],
    ) -> Result<Vec<ClientTorrentRef>, String> {
        Ok(Vec::new())
    }
}

/// A movie or an episode: what a playback progress row is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemKey {
    /// A movie's `media_items.id`.
    Movie(Uuid),
    /// An `episodes.id`.
    Episode(Uuid),
}

/// One `playback_progress` row, as the GraphQL `Progress` shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct ProgressData {
    /// `position_seconds`, `0` when NULL.
    pub position_seconds: i32,
    pub duration_seconds: Option<i32>,
    pub completion_percentage: Option<f64>,
    /// `watched`, `false` when NULL.
    pub watched: bool,
    pub last_watched_at: Option<DateTime<Utc>>,
}

/// A viewer's playback progress, provided by `streaming`.
///
/// The library rolls shows and seasons up itself (`crate::watch`, Elixir's
/// `Playback.WatchStatus` and `NextEpisode`), since only it can read the
/// episodes and files; the hook only reads progress rows. Without a hook
/// nobody has progress: `progress` is null, everything is unwatched, and
/// the next episode is the first one with a file.
#[async_trait]
pub trait WatchState: Send + Sync {
    /// `user`'s progress rows for `keys`; a key without a row is absent.
    async fn progress(
        &self,
        user: &Principal,
        keys: &[ItemKey],
    ) -> Result<HashMap<ItemKey, ProgressData>, String>;

    /// Whether a user other than `user_id` has a progress row for
    /// `media_item_id` or one of `episode_ids` (`Deletion.in_use?/2`'s
    /// progress query). Without an override nobody else has progress.
    async fn progress_by_others(
        &self,
        _user_id: Uuid,
        _media_item_id: Uuid,
        _episode_ids: &[Uuid],
    ) -> Result<bool, String> {
        Ok(false)
    }
}

/// Whether a remembered subtitle choice names a track or turns subtitles
/// off (`SubtitlePreferenceMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleMode {
    Off,
    Track,
}

/// The subtitle a viewer should get for a file (`SubtitlePreference`). For
/// [`SubtitleMode::Off`] the other fields are `None`/`false`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitlePrefData {
    pub mode: SubtitleMode,
    pub language: Option<String>,
    pub forced: bool,
    pub hearing_impaired: bool,
    pub track_title: Option<String>,
}

/// A viewer's audio and subtitle choices and the device profile's verdict,
/// provided by `streaming`. Without a hook there are no preferences and
/// every file is direct-playable (`MediaFile.directPlaySupported` with no
/// profile).
#[async_trait]
pub trait MediaPreferences: Send + Sync {
    /// `user`'s preferred audio languages per media item (movie or show),
    /// most preferred first. An item without a preference is absent.
    async fn audio(
        &self,
        user: &Principal,
        media_item_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<String>>, String>;

    /// The subtitle `user` should get per file (Elixir
    /// `SubtitlePreferences.resolve/2`: their per-show choice over the
    /// operator's `streaming.subtitle_language`). A file with no opinion is
    /// absent.
    async fn subtitle(
        &self,
        user: &Principal,
        files: &[PlayableFile],
    ) -> Result<HashMap<Uuid, SubtitlePrefData>, String>;

    /// Whether a client with this raw `X-Mydia-Device-Profile` value can
    /// play `file` untouched (`Compatibility.check_compatibility/2 ==
    /// :direct_play`).
    fn direct_play_supported(&self, device_profile: &str, file: &PlayableFile) -> bool;
}

/// One subtitle track of a media file (`SubtitleTrack`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the flags are `SubtitleTrack`'s Boolean fields"
)]
pub struct SubtitleTrackData {
    /// The stream index for an embedded track, the `subtitles.id` UUID for
    /// an external one.
    pub track_id: String,
    pub language: String,
    pub title: String,
    pub format: String,
    pub embedded: bool,
    /// False for image subtitles (PGS, `VobSub`).
    pub deliverable: bool,
    pub forced: bool,
    pub hearing_impaired: bool,
}

/// An owned sidecar subtitle file sitting beside a media file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarEntry {
    /// Absolute path (local) or `s3://...` path of the sidecar.
    pub path: String,
    /// The sidecar's filename, parsed for language and flags.
    pub name: String,
    /// The file's bytes; `None` when it could not be read (adoption skips it).
    pub content: Option<Vec<u8>>,
}

/// One media file's sidecar files on disk to reconcile rows against
/// (`Sidecars.reconcile_dir/5`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarReconcileFile {
    pub media_file_id: Uuid,
    /// The media file's basename with its extension removed.
    pub media_basename: String,
    /// The sidecar files the directory walk found this media file owns.
    pub entries: Vec<SidecarEntry>,
}

/// Sidecar reconciliation counts (`Subtitles.Sidecars` tally).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SidecarTally {
    pub adopted: usize,
    pub reaped: usize,
    pub skipped: usize,
    /// Directories whose listing failed (`{directory, reason}` textually).
    pub errors: Vec<String>,
}

/// Subtitle tracks and their bodies, provided by `subtitles`. Without a
/// hook every list is empty and no body is available.
#[async_trait]
pub trait SubtitleTracks: Send + Sync {
    /// Each file's tracks, embedded then external (`Extractor.list_subtitle_tracks/1`).
    async fn tracks(
        &self,
        files: &[PlayableFile],
    ) -> Result<HashMap<Uuid, Vec<SubtitleTrackData>>, String>;

    /// Each file's external subtitle files only, without probing the file
    /// (`Extractor.list_external_subtitle_tracks/1`).
    async fn external(
        &self,
        media_file_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<SubtitleTrackData>>, String>;

    /// A track's body in `format` (`vtt`, `srt`, `ass`, ...), or `None` when
    /// the track is missing, not deliverable or fails (`SubtitleResolver.content/3`).
    async fn content(&self, file: &PlayableFile, track_id: &str, format: &str) -> Option<String>;

    /// Subset of `paths` currently tracked in `subtitles.file_path`
    /// (`SidecarCleanup.tracked_subtitles/1`).
    async fn tracked_paths(&self, _paths: &[String]) -> Result<HashSet<String>, String> {
        Ok(HashSet::new())
    }

    /// Rewrites `subtitles.file_path` from `from_path` to `to_path`
    /// (scoped to `media_file_id` when `Some`).
    async fn repoint_paths(
        &self,
        _media_file_id: Option<Uuid>,
        _from_path: &str,
        _to_path: &str,
    ) -> Result<(), String> {
        Ok(())
    }

    /// Reconciles `subtitles` rows against the sidecar subtitle files beside
    /// `files` (`Subtitles.Sidecars.reconcile_all/1`): adopts an owned sidecar
    /// with no row (origin `sidecar`, filename-parsed language and flags),
    /// leaves rows whose file is on disk alone, and deletes rows whose file is
    /// gone (with the track's stored offset). Without an override nothing is
    /// adopted and no row is reaped.
    async fn reconcile_sidecars(
        &self,
        _files: &[SidecarReconcileFile],
    ) -> Result<SidecarTally, String> {
        Ok(SidecarTally::default())
    }
}

/// The viewer's favorites, provided by `collections`. Without a hook
/// nothing is a favorite.
#[async_trait]
pub trait FavoriteState: Send + Sync {
    /// Of `media_item_ids`, those in `user`'s favorites.
    async fn is_favorite(
        &self,
        user: &Principal,
        media_item_ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, String>;

    /// Whether `media_item_id` sits in a collection owned by someone other
    /// than `user_id` (`Deletion.in_use?/2`'s collection query). Without an
    /// override no other user's collection holds it.
    async fn in_other_users_collection(
        &self,
        _user_id: Uuid,
        _media_item_id: Uuid,
    ) -> Result<bool, String> {
        Ok(false)
    }
}

/// A library path (`LibraryPath`), stored or declared in the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the flags are the `library_paths` table's columns"
)]
pub struct LibraryPathData {
    /// A UUID, or `runtime::library_path::<path>` for a declared one.
    pub id: String,
    pub path: String,
    /// `movies`, `series` or `mixed`.
    pub r#type: String,
    pub monitored: bool,
    pub scan_interval: Option<i32>,
    pub last_scan_at: Option<DateTime<Utc>>,
    pub auto_organize: bool,
    pub auto_import: bool,
    pub write_nfo: bool,
    pub auto_rename: bool,
    pub tv_metadata_source: Option<String>,
}

/// The `library_paths` table, provided by `settings` (which depends on this
/// slice). Without a hook there are no libraries and no file has a local
/// path.
#[async_trait]
pub trait LibraryPathDirectory: Send + Sync {
    /// Enabled stored libraries, then declared ones
    /// (`Settings.list_library_paths/0`).
    async fn list(&self) -> Result<Vec<LibraryPathData>, String>;

    /// One library by id, stored (disabled ones too) or declared
    /// (`Settings.get_library_path!/1`).
    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String>;

    /// The root path of each stored library in `ids` (a local directory or
    /// `s3://<backend>/<prefix>`), disabled ones included.
    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String>;

    /// [`roots`](Self::roots) inside the caller's transaction. The default
    /// calls the non-transactional method, for directory hooks that hold no
    /// database state.
    async fn roots_in(
        &self,
        _txn: &sea_orm::DatabaseTransaction,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, String> {
        self.roots(ids).await
    }

    /// The root of every stored library (`from lp in LibraryPath, select:
    /// lp.path`), disabled ones included, declared ones not: the trash audit
    /// and the storage backend delete check walk them. The default reads
    /// [`list`](Self::list).
    async fn all_roots(&self) -> Result<Vec<(Uuid, String)>, String> {
        Ok(self
            .list()
            .await?
            .into_iter()
            .filter_map(|p| Uuid::parse_str(&p.id).ok().map(|id| (id, p.path)))
            .collect())
    }

    /// Records a library scan's state on a stored row (`last_scan_status`,
    /// `last_scan_error`, and `last_scan_at` when `record.at` is set), as
    /// `LibraryScanner` does through `Settings.update_library_path/2`.
    /// Declared (`runtime::`) ids are never passed. Without an override
    /// nothing is recorded.
    async fn record_scan(&self, _id: Uuid, _record: ScanRecord) -> Result<(), String> {
        Ok(())
    }

    /// Whether `id` is a disabled stored library (`LibraryPath.disabled`).
    /// Declared paths are never disabled. Without an override no path is
    /// disabled.
    async fn disabled(&self, _id: &str) -> Result<bool, String> {
        Ok(false)
    }

    /// The library flagged as the default target for `kind` (`movies` or
    /// `series`), disabled ones excluded (`Settings.default_library_for/1`).
    /// Without an override there is no default.
    async fn default_path(&self, _kind: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(None)
    }

    /// Category subdirectory mappings (`library_paths.category_paths`).
    async fn category_paths(&self, _id: &str) -> Result<BTreeMap<String, String>, String> {
        Ok(BTreeMap::new())
    }

    /// Display name (`LibraryPath.display_name/1`), defaulting to path.
    async fn display_name(&self, id: &str) -> Result<Option<String>, String> {
        Ok(self.get(id).await?.map(|p| p.path))
    }
}

/// A scan state for [`LibraryPathDirectory::record_scan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanRecord {
    /// `in_progress`, `success` or `failed` (Elixir's `last_scan_status`).
    pub status: &'static str,
    pub error: Option<String>,
    /// The new `last_scan_at`; `None` leaves it unchanged.
    pub at: Option<DateTime<Utc>>,
}

/// Search sections other slices own, provided by `collections` (the
/// `COLLECTION` section of `search`). Without a hook there is no such
/// section.
#[async_trait]
pub trait SearchExtras: Send + Sync {
    /// `user`'s own and shared collections matching `query`, as the
    /// [`SearchKind::Collection`](crate::search::SearchKind::Collection)
    /// section: every token matches the name, best rank first then by name,
    /// at most `limit` results, `total_count` the number of matches. Results
    /// carry `subtitle` `"<n> items"` and a poster path. Use
    /// [`crate::search::contains_expr`] and [`crate::search::rank_expr`] (with
    /// the database's backend) for the match and the score. `None` or a section with no matches is left
    /// out.
    async fn collections(
        &self,
        user: &Principal,
        query: &Normalized,
        limit: u64,
    ) -> Result<Option<SearchSection>, String>;
}

/// A TMDB curated list the trending ranking walks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CuratedListKind {
    Trending,
    Popular,
}

/// One page of a curated list: its TMDB ids in list order (an id that is
/// not an integer is left out) and the list's page count, when known.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CuratedPage {
    pub tmdb_ids: Vec<i64>,
    pub total_pages: Option<u32>,
}

/// The metadata relay's curated lists (`Metadata.fetch_curated_list/2`),
/// provided by `metadata`, for `trendingInLibrary`
/// ([`crate::Library::trending_in_library`]). Without a hook the ranking
/// fails, as Elixir's does when the relay is unreachable.
#[async_trait]
pub trait CuratedLists: Send + Sync {
    /// Page `page` (from 1) of `list` for `kind` (`movie` or `tv_show`).
    async fn page(
        &self,
        list: CuratedListKind,
        kind: &str,
        page: u32,
    ) -> Result<CuratedPage, String>;
}

/// TMDB's live recommendations for one title, provided by `metadata`, for the
/// player's `similar`. Without a hook `similar` reads the recommendations
/// stored with the item, which a show fetched from TVDB never has.
#[async_trait]
pub trait Recommendations: Send + Sync {
    /// The TMDB ids recommended for `tmdb_id` of `kind` (`movie` or
    /// `tv_show`), best first. An id may repeat.
    async fn tmdb_ids(&self, tmdb_id: i64, kind: &str) -> Result<Vec<i64>, String>;
}

/// What a viewer's exclusive sidebar sections claim away from the built-in
/// `/movies` and `/tv` listings and their counts (Elixir's
/// `Collections.claimed_categories/1` and `excluded_queries/1`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SectionClaims {
    /// Categories dropped from the pages; an unclassified item stays.
    pub categories: Vec<String>,
    /// Items any of these match are dropped (`id NOT IN (... WHERE p)`).
    pub predicates: Vec<ItemPredicate>,
}

/// The viewer's exclusive sections, provided by `collections` (sections
/// are pinned smart collections). Without a hook nothing is claimed.
#[async_trait]
pub trait SectionExclusions: Send + Sync {
    /// What `user`'s own exclusive sections claim. Sections whose rules
    /// cannot be read claim nothing (fail open).
    async fn claims(&self, user: &Principal) -> Result<SectionClaims, String>;
}

/// Match verdict returned by [`MetadataLookup::match_candidates`]
/// (`Mydia.Library.Structs.MatchResult`).
#[derive(Debug, Clone, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "fields mirror Elixir MatchResult + ParsedFileInfo flags"
)]
pub struct CandidateMatchResult {
    pub candidate_id: Uuid,
    /// `"tmdb"` or `"tvdb"`.
    pub provider_type: String,
    pub provider_id: String,
    pub title: String,
    pub year: Option<i32>,
    /// `"movie"` or `"tv_show"`.
    pub media_type: String,
    pub confidence: f64,
    pub from_local_db: bool,
    pub season: Option<i32>,
    pub episodes: Vec<i32>,
    pub is_sample: bool,
    pub is_trailer: bool,
    pub is_extra: bool,
}

/// Outcome for one candidate returned by [`MetadataLookup::match_candidates`].
#[derive(Debug, Clone, PartialEq)]
pub enum CandidateMatchOutcome {
    Matched(CandidateMatchResult),
    NoMatch,
    Error(String),
}

/// An episode returned by [`MetadataLookup::fetch_by_ref`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderEpisode {
    pub season_number: i32,
    pub episode_number: i32,
    pub title: Option<String>,
    pub air_date: Option<NaiveDate>,
    pub absolute_number: Option<i32>,
    pub provider_episode_id: Option<String>,
    pub metadata_json: Option<String>,
}

/// A TMDB franchise's member ids and name, as
/// [`MetadataLookup::collection_parts`] returns them for the add path's
/// franchise-library vote (`FranchiseLibrary.library_for_collection/3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCollection {
    pub name: Option<String>,
    /// The TMDB ids of the collection's member movies.
    pub part_tmdb_ids: Vec<i32>,
}

/// Full metadata returned by [`MetadataLookup::fetch_by_ref`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderMetadata {
    /// `"tmdb"` or `"tvdb"`.
    pub provider_type: String,
    pub provider_id: i64,
    /// `"movie"` or `"tv_show"`.
    pub media_type: String,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
    /// Serialized `MediaMetadata` JSON for `media_items.metadata`.
    pub metadata_json: Option<String>,
    pub episodes: Vec<ProviderEpisode>,
}

/// Errors from [`MetadataLookup::fetch_by_ref`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetadataFetchError {
    NotFound,
    Invalid(String),
    Unavailable(String),
}

impl std::fmt::Display for MetadataFetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MetadataFetchError::NotFound => f.write_str("not_found"),
            MetadataFetchError::Invalid(msg) | MetadataFetchError::Unavailable(msg) => {
                f.write_str(msg)
            }
        }
    }
}

/// One catalog search hit from [`MetadataLookup::search`], restricted to what
/// the Fix Match picker shows (`Mydia.Metadata.Structs.SearchResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProviderSearchResult {
    pub provider_id: String,
    /// `tmdb` or `tvdb`.
    pub provider: String,
    /// `movie` or `tv_show`.
    pub media_type: String,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub poster_path: Option<String>,
}

/// External metadata lookup and candidate matching, provided by `metadata`
/// (`Metadata.fetch_by_ref/3`, `Metadata.search/2` and
/// `BatchMatcher.match_paths/2`). Without a hook, manual match reports the
/// provider unavailable, Fix Match search fails and import runs / rematch
/// defer matching.
#[async_trait]
pub trait MetadataLookup: Send + Sync {
    async fn fetch_by_ref(
        &self,
        provider_type: &str,
        provider_id: i64,
        media_type: &str,
        fetch_episodes: bool,
        season_order: Option<&str>,
    ) -> Result<ProviderMetadata, MetadataFetchError>;

    async fn match_candidates(
        &self,
        library_path: &LibraryPathData,
        candidates: &[OutstandingCandidate],
    ) -> Result<HashMap<Uuid, CandidateMatchOutcome>, String>;

    /// `Metadata.fetch_by_ref/3` (uncached) for the add path
    /// (`Media.Add.resolve_attrs/4`) and its poster lookup, with Elixir's
    /// default `append_to_response`. `fetch_episodes` asks a TV show for its
    /// seasons' episodes. Without an override it answers as
    /// [`MetadataLookup::fetch_by_ref`] does.
    async fn fetch_add_metadata(
        &self,
        provider_type: &str,
        provider_id: i64,
        media_type: &str,
        fetch_episodes: bool,
    ) -> Result<ProviderMetadata, MetadataFetchError> {
        self.fetch_by_ref(provider_type, provider_id, media_type, fetch_episodes, None)
            .await
    }

    /// `Metadata.search/3` for the add path's TVDB title-search fallback
    /// (`Add.lookup_and_add_tvdb_id/2`). Without an override there is no
    /// search.
    async fn search_add(
        &self,
        _provider_type: &str,
        _media_type: &str,
        _query: &str,
        _year: Option<i32>,
    ) -> Result<Vec<ProviderSearchResult>, MetadataFetchError> {
        Err(MetadataFetchError::Unavailable(
            "metadata search unavailable".into(),
        ))
    }

    /// `Metadata.fetch_collection/2`'s member movies, for the add path's
    /// franchise-library pick (`FranchiseLibrary.library_for_collection/3`).
    /// Without an override no collection parts are known.
    async fn collection_parts(
        &self,
        _collection_id: i64,
    ) -> Result<Option<ProviderCollection>, MetadataFetchError> {
        Ok(None)
    }

    /// `Metadata.search/3` plus `RemoteFilter.filter/3` (`FixMatch.search/6`):
    /// searches `provider_type` for `media_type`, retrying without `year`
    /// when the year filter finds nothing, and drops hits `restrictions`
    /// may not see. Without an override there is no search.
    async fn search(
        &self,
        _provider_type: &str,
        _media_type: &str,
        _query: &str,
        _year: Option<i32>,
        _restrictions: &Restrictions,
    ) -> Result<Vec<ProviderSearchResult>, MetadataFetchError> {
        Err(MetadataFetchError::Unavailable(
            "metadata search unavailable".into(),
        ))
    }

    /// `Metadata.fetch_season_by_ref_cached/4` (`ProviderSwitch`'s season
    /// prefetch): one season's episodes. A TVDB season needs its
    /// `tvdb_season_id`. Without an override there is no season data.
    async fn fetch_season(
        &self,
        _provider_type: &str,
        _provider_id: i64,
        _season_number: i32,
        _tvdb_season_id: Option<i64>,
        _original_language: Option<&str>,
    ) -> Result<Vec<ProviderEpisode>, MetadataFetchError> {
        Err(MetadataFetchError::Unavailable(
            "metadata season unavailable".into(),
        ))
    }
}

/// Download row data needed by [`DownloadImporter`] consumers
/// (`Mydia.Jobs.MediaImport` and `Mydia.Jobs.MediaRematch`).
#[derive(Debug, Clone)]
pub struct DownloadRecord {
    pub id: Uuid,
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub library_path_id: Option<Uuid>,
    pub title: String,
    pub download_client: Option<String>,
    pub download_client_id: Option<String>,
    pub completed_at: Option<DateTime<Utc>>,
    pub imported_at: Option<DateTime<Utc>>,
    pub removal_requested_at: Option<DateTime<Utc>>,
    pub match_status: Option<String>,
    pub metadata: Option<Value>,
    pub path_mapping_remote_prefix: Option<String>,
    pub path_mapping_local_prefix: Option<String>,
    /// The client's configured download root (`DownloadClientConfig.download_directory`).
    pub download_directory: Option<String>,
    /// Whether the client writes one folder per job (`ClientRemoval.job_folder_client?`).
    pub job_folder_client: bool,
}

/// Outcome attributes of a failed import attempt (`MediaImport.Failure`).
#[derive(Debug, Clone)]
pub struct DownloadImportFailure {
    /// The user-facing message stored as `import_last_error`.
    pub message: String,
    /// Short failure tag stored as `import_failure_reason` (`path_mapping_mismatch`, ...).
    pub failure_reason: Option<String>,
    /// The client-reported path stored as `import_reported_path`.
    pub reported_path: Option<String>,
    pub attempt: i32,
    pub terminal: bool,
}

impl DownloadImportFailure {
    pub fn new(message: String, attempt: i32, terminal: bool) -> Self {
        Self {
            message,
            failure_reason: None,
            reported_path: None,
            attempt,
            terminal,
        }
    }

    #[must_use]
    pub fn with_reason(mut self, reason: &str) -> Self {
        self.failure_reason = Some(reason.to_owned());
        self
    }

    #[must_use]
    pub fn with_reported_path(mut self, path: &str) -> Self {
        self.reported_path = Some(path.to_owned());
        self
    }
}

/// One source file belonging to a download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadSourceFile {
    pub path: String,
    pub size: Option<i64>,
}

/// Completion update recorded back on a download row after `MediaImport`.
#[derive(Debug, Clone)]
pub struct DownloadImportComplete {
    pub imported_at: DateTime<Utc>,
    pub match_status: Option<String>,
    pub metadata: Option<Value>,
    pub clear_retry: bool,
}

/// Download state and client file access for `Mydia.Jobs.MediaImport` and
/// `Mydia.Jobs.MediaRematch`, provided by `downloads`.
///
/// `consumes_source`, `list_download_files` and `map_path` answer
/// `"database_error"` when the settings behind them cannot be read, which the
/// import retries.
#[async_trait]
pub trait DownloadImporter: Send + Sync {
    async fn get_download(&self, download_id: Uuid) -> Result<Option<DownloadRecord>, String>;

    async fn list_download_files(
        &self,
        download: &DownloadRecord,
        save_path: Option<&str>,
    ) -> Result<Vec<DownloadSourceFile>, String>;

    /// Whether the import takes the files over, because the client does not
    /// seed them.
    async fn consumes_source(&self, _download: &DownloadRecord) -> Result<bool, String> {
        Ok(false)
    }

    async fn record_import_success(
        &self,
        download_id: Uuid,
        update: DownloadImportComplete,
    ) -> Result<(), String>;

    async fn record_import_failure(
        &self,
        download_id: Uuid,
        failure: DownloadImportFailure,
    ) -> Result<(), String>;

    /// Replaces the download row's `metadata` JSON (`Downloads.update_download/2`).
    /// Used by early imports and failure candidate snapshots.
    async fn update_download_metadata(
        &self,
        download_id: Uuid,
        metadata: Value,
    ) -> Result<(), String>;

    /// Flags unresolved files (`FileImport.flag_unresolved_files/2`): sets
    /// `match_status: "unresolved_files"` and replaces `metadata`.
    async fn set_unresolved_files(&self, download_id: Uuid, metadata: Value) -> Result<(), String>;

    /// Applies the configured path mappings to `path` (`PathMapping.rewrite/1`).
    async fn map_path(&self, path: &str) -> Result<String, String> {
        Ok(path.to_owned())
    }

    async fn remove_from_client(&self, _download: &DownloadRecord) -> Result<(), String> {
        Ok(())
    }

    async fn update_rematch_metadata(
        &self,
        download_id: Uuid,
        metadata: Value,
    ) -> Result<(), String>;

    /// [`update_rematch_metadata`](Self::update_rematch_metadata) inside the
    /// caller's transaction, so the provenance stamp commits or rolls back
    /// with the relink. A download row that is gone is skipped (Elixir's
    /// stale changeset leaves a correct relink in place). The default calls
    /// the non-transactional method, for hooks that do not touch the database.
    async fn update_rematch_metadata_in(
        &self,
        _txn: &sea_orm::DatabaseTransaction,
        download_id: Uuid,
        metadata: Value,
    ) -> Result<(), String> {
        self.update_rematch_metadata(download_id, metadata).await
    }

    async fn record_rematch_failure(&self, download_id: Uuid, error: &str) -> Result<(), String>;

    /// `Downloads.broadcast_download_update/1`: republishes the download's
    /// update event so open download views refresh after a job changed the row.
    async fn broadcast_download_update(&self, download_id: Uuid) -> Result<(), String>;
}

/// A torrent still in a download client that the client should forget when
/// its media item is removed (`Mydia.Media.Deletion.client_torrents/1`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClientTorrentRef {
    pub client: String,
    pub client_id: String,
}

/// Client-torrent cleanup for a removed media item, provided by `downloads`.
/// `Deletion.enqueue_client_removals/2` enqueues one `RemoveClientTorrent`
/// job per torrent for a deleting item: the union of the downloads rows
/// (`DownloadActivity::client_torrents`), which cascade away with the item,
/// and the media files' flattened provenance, both read before the delete
/// transaction. The implementation inserts each job in the caller's delete
/// transaction, so the jobs commit or roll back with the delete and a failed
/// enqueue aborts it. Without a hook, torrents already in a client are left
/// behind.
#[async_trait]
pub trait TorrentRemoval: Send + Sync {
    async fn enqueue_removals_in(
        &self,
        txn: &sea_orm::DatabaseTransaction,
        media_item_id: Uuid,
        episode_ids: &[Uuid],
        torrents: &[ClientTorrentRef],
        delete_files: bool,
    ) -> Result<(), String>;

    /// Library files imported from `torrents` were deleted for good while
    /// their items stay. Called after the rows and the bytes are gone; the
    /// torrents may still have other files in the library.
    async fn files_deleted(&self, torrents: &[ClientTorrentRef]) -> Result<(), String>;
}

/// A subtitle sidecar planned for removal (`DiskRemoval.plan/1`'s
/// `subtitle_paths`): the stored subtitle row and the file it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedSidecar {
    pub media_file_id: Uuid,
    pub subtitle_id: Uuid,
    pub path: String,
}

/// Subtitle-sidecar cleanup for deleted media files, provided by `subtitles`
/// in `Mydia.Media.DiskRemoval`'s two steps. `plan_sidecars` runs before the
/// delete transaction, while the subtitle rows still exist: given
/// `(media_file_id, video_path)` for each planned file it returns the
/// sidecars sitting in the same directory as their own video. Nothing is
/// removed. `remove_sidecars` runs after the rows are gone, for the videos
/// that were actually removed from disk only, and deletes the sidecars'
/// bytes (and any row or track setting still there). Without a hook,
/// external subtitle files are left on disk.
#[async_trait]
pub trait SubtitleRemoval: Send + Sync {
    async fn plan_sidecars(&self, files: &[(Uuid, String)]) -> Result<Vec<PlannedSidecar>, String>;

    async fn remove_sidecars(&self, planned: &[PlannedSidecar]) -> Result<(), String>;
}

/// Pending media-request auto-approval when a title is added
/// (`MediaRequests.auto_approve_matching_requests/2`), provided by
/// `requests`. It approves every pending request matching the added item's
/// type and provider ids and links it to the new item. `approved_by` is the
/// adding user (`MediaRequests.resolve_approved_by_id/1`: the actor when it
/// is a user account), else `None`. Without a hook, adding an item approves
/// no pending requests.
#[async_trait]
pub trait RequestAutoApprover: Send + Sync {
    /// Returns how many requests were approved.
    async fn auto_approve(
        &self,
        media_type: &str,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
        media_item_id: Uuid,
        approved_by: Option<Uuid>,
    ) -> Result<usize, String>;

    /// [`auto_approve`](Self::auto_approve) inside the caller's transaction.
    /// The default calls the non-transactional method, for hooks that do not
    /// touch the database.
    async fn auto_approve_in(
        &self,
        _txn: &sea_orm::DatabaseTransaction,
        media_type: &str,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
        media_item_id: Uuid,
        approved_by: Option<Uuid>,
    ) -> Result<usize, String> {
        self.auto_approve(media_type, tmdb_id, tvdb_id, media_item_id, approved_by)
            .await
    }

    /// Whether a user other than `user_id` has a request linked to
    /// `media_item_id` (`Deletion.in_use?/2`'s requests query). Without an
    /// override no request references the item.
    async fn requested_by_others(
        &self,
        _user_id: Uuid,
        _media_item_id: Uuid,
    ) -> Result<bool, String> {
        Ok(false)
    }
}

/// `.nfo` sidecar writing for a media item (`Mydia.Metadata.NfoWriter`),
/// provided by `metadata`. The library's import, promotion and refresh paths
/// call it after the database work commits. Without a hook, no `.nfo` file is
/// written. `.nfo` removal (`NfoWriter.delete_nfo_for_file/1`) lives in the
/// library itself (`trash::store::delete_nfo_for_file`), since it needs no
/// XML.
#[async_trait]
pub trait MediaNfoWriter: Send + Sync {
    /// `NfoWriter.maybe_write_nfos/1`: writes the item's `.nfo` files for
    /// every active file in a library path with `write_nfo` enabled
    /// (`tvshow.nfo`, `season.nfo`, episode/movie `<filename>.nfo`). A
    /// failure is logged, never returned to the caller.
    async fn maybe_write_nfos(
        &self,
        library: &crate::Library,
        media_item_id: Uuid,
    ) -> Result<(), String>;
}

/// Smart Space episode keeps carried to their seasons before a provider
/// switch deletes the episodes (`SmartSpace.Rules.carry_episode_keeps_to_seasons/1`),
/// and kept again when a file Smart Space trashed is restored
/// (`Rules.keep/2`), provided by `collections`. A carry runs inside the
/// switch transaction so a failed insert rolls the whole switch back.
/// Without a hook no keeps are carried, no restored episode is kept and the
/// switch proceeds.
#[async_trait]
pub trait EpisodeKeeps: Send + Sync {
    async fn carry_to_seasons(
        &self,
        _txn: &sea_orm::DatabaseTransaction,
        _media_item_id: Uuid,
    ) -> Result<usize, String> {
        Ok(0)
    }

    /// Keeps an episode whose file Smart Space had trashed and that has just
    /// been restored (`Rules.keep({:episode, media_item_id, episode_id},
    /// nil)`), so the next Smart Space run does not trash it again. The
    /// caller logs a failure; the file is already back. Without an override
    /// no keep is recorded.
    async fn keep_restored_episode(
        &self,
        _media_item_id: Uuid,
        _episode_id: Uuid,
    ) -> Result<(), String> {
        Ok(())
    }
}

/// Account add preferences (`UserPreference.add_*` keys), provided by
/// `accounts` (through the `AddPreferences` hook).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserAddPreferences {
    pub movie_library_path_id: Option<String>,
    pub series_library_path_id: Option<String>,
    pub quality_profile_id: Option<Uuid>,
    pub monitored: Option<bool>,
    pub season_monitoring: Option<String>,
    pub search_on_add: Option<bool>,
}

/// A user's `add_*` preferences, provided by the `accounts` slice. Without a
/// hook, [`Library::resolve_add_defaults`](crate::Library::resolve_add_defaults)
/// skips the user-preference layer.
#[async_trait]
pub trait AddPreferences: Send + Sync {
    async fn add_preferences(&self, user_id: Uuid) -> Result<UserAddPreferences, String>;
}

/// Library rescan notification for native media servers, provided by
/// `media_servers` (`Mydia.MediaServer.Notifier.notify_all/1`): after an
/// import, partial import, move or re-match every enabled media server is
/// told to refresh its library. `path` is Elixir's optional path hint
/// (Jellyfin ignores it and refreshes the whole library). Without a hook,
/// media servers are never notified.
#[async_trait]
pub trait MediaServerNotifier: Send + Sync {
    async fn notify_all(&self, path: Option<&str>) -> Result<(), String>;
}

/// One `search_backoffs` row as the upgrade domain needs it
/// (`Mydia.Search.SearchBackoff`): its next eligible time and when its first
/// failure landed (the 90-day language give-up clock).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeBackoff {
    pub next_eligible_at: Option<DateTime<Utc>>,
    pub first_failed_at: Option<DateTime<Utc>>,
}

/// Search-backoff reads and deletes for upgrades, provided by `indexers`
/// (which owns `search_backoffs`). Without a hook no bucket is backing off
/// and none is given up, so every search is eligible.
#[async_trait]
pub trait UpgradeBackoffs: Send + Sync {
    /// The backoff row for `(resource_type, resource_id)` (with
    /// `season_number` for a season bucket), if any.
    async fn backoff(
        &self,
        resource_type: &str,
        resource_id: Uuid,
        season_number: Option<i32>,
    ) -> Result<Option<UpgradeBackoff>, String>;

    /// `resource_id`s whose `next_eligible_at` is set and after `now`
    /// (`Upgrades.backed_off_ids/1`), distinct.
    async fn backing_off_ids(
        &self,
        resource_type: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<Uuid>, String>;

    /// `resource_id`s whose `first_failed_at` is set and before `cutoff`
    /// (`Upgrades.given_up_ids/1`), distinct.
    async fn given_up_ids(
        &self,
        resource_type: &str,
        cutoff: DateTime<Utc>,
    ) -> Result<Vec<Uuid>, String>;

    /// Deletes the item's and its episodes' language backoff rows
    /// (`Upgrades.audio_preference_changed/1`): the `movie_language_upgrade`
    /// and `season_language_upgrade` rows for the item, and every
    /// `episode_language_upgrade` row for its episodes. Quality buckets stay.
    async fn clear_language_backoffs(
        &self,
        media_item_id: Uuid,
        episode_ids: &[Uuid],
    ) -> Result<(), String>;
}

/// An episode's `(media_item_id, season_number)` identity for active season
/// pack filtering (`Queue.reject_episodes_in_active_season_packs/1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EpisodeSeasonKey {
    pub episode_id: Uuid,
    pub media_item_id: Uuid,
    pub season_number: i32,
}

/// What the upgrade domain needs from a download row: its title (the last
/// audio-language evidence for an untagged file) and whether it came from a
/// season pack (rejected pack copies are never blacklisted).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeDownloadInfo {
    pub title: Option<String>,
    pub season_pack: bool,
}

/// Download state and release-blacklist actions for upgrades, provided by
/// `downloads` (which owns `downloads` and `release_blacklist`). Without a
/// hook no download occupies an item, no active season pack hides episodes,
/// and no rejected upgrade release is blacklisted.
#[async_trait]
pub trait UpgradeDownloads: Send + Sync {
    /// `Download.occupying/1` media item ids (`occupying_media_item_ids/0`).
    async fn occupying_media_item_ids(&self) -> Result<HashSet<Uuid>, String>;

    /// `Download.occupying/1` episode ids (`occupying_episode_ids/0`).
    async fn occupying_episode_ids(&self) -> Result<HashSet<Uuid>, String>;

    /// Of `episodes`, the ids covered by an active season-pack download's
    /// `(media_item_id, season_number)`
    /// (`Queue.reject_episodes_in_active_season_packs/1`).
    async fn episodes_in_active_season_packs(
        &self,
        episodes: &[EpisodeSeasonKey],
    ) -> Result<HashSet<Uuid>, String>;

    /// The download row `download_id` as [`UpgradeDownloadInfo`], or `None`
    /// when it is gone.
    async fn upgrade_download(
        &self,
        download_id: Uuid,
    ) -> Result<Option<UpgradeDownloadInfo>, String>;

    /// Blacklists a rejected upgrade release (`Upgrades.maybe_blacklist_download/2`):
    /// no-op (`false`) for a season pack, else inserts an `upgrade_rejected`
    /// blacklist row for the download's `(indexer, guid)` with its ban
    /// options. Failures are logged and answered `false`. `media_file_id` is
    /// the rejected copy, for the log line.
    async fn blacklist_upgrade_release(
        &self,
        download_id: Uuid,
        media_file_id: Option<Uuid>,
    ) -> Result<bool, String>;

    /// Blacklists a release an upgrade grab imported onto the very file it
    /// was meant to replace (`Upgrades.blacklist_redundant_upgrade/2`).
    /// Logs the warning; season packs are skipped as above.
    async fn blacklist_redundant_upgrade(
        &self,
        download_id: Uuid,
        target_media_file_id: Uuid,
    ) -> Result<bool, String>;
}

/// Job-construction hooks for the upgrade workers, provided by `indexers`
/// (which owns the `Mydia.Jobs.UpgradeSweep` and `Mydia.Jobs.UpgradeFinalize`
/// worker definitions). `library` pairs these with the kernel `Jobs` handle
/// to enqueue them from analysis and audio-preference changes.
pub trait UpgradeJobFactory: Send + Sync {
    fn sweep_job(&self, args: Value) -> mydia_jobs::NewJob;
    fn finalize_job(&self, args: Value) -> mydia_jobs::NewJob;
}

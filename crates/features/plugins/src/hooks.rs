//! Seams between the plugin platform and the rest of Mydia.
//!
//! Elixir's plugin host functions call `Mydia.Accounts`, `Mydia.Media`,
//! `Mydia.Collections`, `Mydia.Metadata`, `Mydia.Playback`,
//! `Mydia.MediaRequests` and `Mydia.Downloads` directly. In this port those
//! calls go through [`PlatformHooks`] so a slice can supply its own service
//! wiring (or a test double) and the plugin crate only depends on the public
//! service APIs of those slices where one exists. [`DefaultHooks`] implements
//! what those public APIs can express today; methods without a public service
//! API return an explicit unsupported error and are marked `SIMPLIFIED`.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use mydia_accounts::Accounts;
use mydia_collections::Collections;
use mydia_collections::manage::CollectionAttrs;
use mydia_config::ConfigHandle;
use mydia_core::auth::{AuthMethod, Principal, Role};
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_downloads::Downloads;
use mydia_downloads::DownloadsActivity;
use mydia_downloads::history::ListDownloads;
use mydia_events::EventBus;
use mydia_library::Library;
use mydia_library::add::{AddMediaError, AddMediaInput, AddMediaOutcome};
use mydia_library::add_defaults::{AddDefaults, AddDefaultsOptions};
use mydia_library::api_items::ExternalId;
use mydia_library::detail::MediaDetail;
use mydia_library::hooks::{
    AddPreferences, FavoriteState, ItemKey, LibraryPathData, LibraryPathDirectory, ProgressData,
    RequestAutoApprover, ScanRecord, UserAddPreferences, WatchState,
};
use mydia_library::search::{SearchKind, SearchResult as LibraryHit};
use mydia_metadata::add::{ResolveOptions, resolve_attrs};
use mydia_metadata::lookup::MetadataLookupImpl;
use mydia_metadata::{FetchOptions, MediaKind, Metadata, Provider, Ref, SearchOptions};
use mydia_requests::{
    CreateRequestInput, MediaRequestView, RequestMediaType, RequestStatus, RequestsService,
};
use mydia_streaming::playback::{Attr, Playback, PlaybackPageRow};
use sea_orm::DatabaseTransaction;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{PluginError, PluginErrorType};

/// An unrestricted (`Scope.system()`) principal for service reads.
pub fn system_principal() -> Principal {
    Principal::new(
        Uuid::nil(),
        Role::Admin,
        mydia_core::auth::Restrictions::default(),
        None,
        AuthMethod::ApiKey,
    )
}

/// A user principal built from a stored user and their restrictions.
pub async fn principal_for(
    accounts: &Accounts,
    user_id: Uuid,
) -> Result<Option<Principal>, PluginError> {
    let Some(user) = accounts
        .get_user(user_id)
        .await
        .map_err(|e| PluginError::internal(e.to_string()))?
    else {
        return Ok(None);
    };
    let restrictions = accounts
        .restrictions(user_id)
        .await
        .map_err(|e| PluginError::internal(e.to_string()))?;
    Ok(Some(Principal::new(
        user.id,
        user.role,
        restrictions,
        None,
        AuthMethod::Session,
    )))
}

/// The curated media-item projection exposed to plugins.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MediaItemProjection {
    pub id: Uuid,
    pub item_type: String,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
    pub overview: Option<String>,
    pub tagline: Option<String>,
    pub runtime: Option<i64>,
    pub genres: Vec<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub rating: Option<f64>,
}

impl MediaItemProjection {
    pub fn from_detail(detail: &MediaDetail) -> Self {
        Self {
            id: detail.id,
            item_type: detail.kind.as_str().to_owned(),
            title: detail.title.clone(),
            original_title: detail.original_title.clone(),
            year: detail.year,
            tmdb_id: detail.tmdb_id,
            tvdb_id: detail.tvdb_id,
            imdb_id: detail.imdb_id.clone(),
            overview: detail.overview.clone(),
            tagline: None,
            runtime: detail.runtime,
            genres: detail.genres.clone(),
            poster_path: detail.poster_path.clone(),
            backdrop_path: detail.backdrop_path.clone(),
            rating: detail.vote_average,
        }
    }

    pub fn from_page_row(row: mydia_library::MediaItemPageRow) -> Self {
        Self {
            id: row.id,
            item_type: row.item_type,
            title: row.title,
            original_title: row.original_title,
            year: row.year,
            tmdb_id: row.tmdb_id,
            tvdb_id: row.tvdb_id,
            imdb_id: row.imdb_id,
            overview: row.overview,
            tagline: row.tagline,
            runtime: row.runtime,
            genres: row.genres,
            poster_path: row.poster_path,
            backdrop_path: row.backdrop_path,
            rating: row.rating,
        }
    }
}

/// A library ownership projection (`library_item` namespace).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryItemProjection {
    pub id: Uuid,
    pub item_type: String,
    pub title: String,
    pub year: Option<i32>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
    pub owned: bool,
    pub updated_at: DateTime<Utc>,
}

/// A playback progress row projected for plugins.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybackProgressRow {
    pub user_id: Uuid,
    pub item_type: String,
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
    pub season_number: Option<i32>,
    pub episode_number: Option<i32>,
    pub watched: bool,
    pub position_seconds: Option<i32>,
    pub duration_seconds: Option<i32>,
    pub last_watched_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    pub origin: Option<String>,
}

impl PlaybackProgressRow {
    fn from_page_row(row: PlaybackPageRow) -> Self {
        Self {
            user_id: row.user_id,
            item_type: row.item_type,
            media_item_id: row.media_item_id,
            episode_id: row.episode_id,
            tmdb_id: row.tmdb_id,
            tvdb_id: row.tvdb_id,
            imdb_id: row.imdb_id,
            season_number: row.season_number,
            episode_number: row.episode_number,
            watched: row.watched,
            position_seconds: row.position_seconds,
            duration_seconds: row.duration_seconds,
            last_watched_at: row.last_watched_at,
            updated_at: row.updated_at,
            origin: row.last_write_origin,
        }
    }
}

/// A cursor for keyset pagination (`(updated_at, id)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageCursor {
    pub updated_at: DateTime<Utc>,
    pub id: Uuid,
}

/// A normalized search hit (`search-hit` record).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    /// `library` or `catalog`.
    pub kind: String,
    pub item_type: String,
    pub title: String,
    pub year: Option<i32>,
    pub media_item_id: Option<Uuid>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub poster_path: Option<String>,
    pub overview: Option<String>,
    pub vote_count: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestRow {
    pub id: Uuid,
    pub title: String,
    pub media_type: String,
    pub status: String,
    pub year: Option<i32>,
    pub tmdb_id: Option<i32>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadRow {
    pub id: Uuid,
    pub title: String,
    pub status: String,
    pub progress: Option<f64>,
    pub eta_seconds: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollectionRow {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub item_count: u64,
    pub is_system: bool,
    pub updated_at: Option<DateTime<Utc>>,
}

/// External ids for the matcher (`imdb`, `tvdb`, `tmdb`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExternalIds {
    pub imdb: Option<String>,
    pub tvdb: Option<i32>,
    pub tmdb: Option<i32>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
}

/// A resolved episode's show title and coordinates, for confirmation text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeLabel {
    pub show_title: String,
    pub season_number: i32,
    pub episode_number: i32,
}

/// A resolved local content reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentRef {
    Movie(Uuid),
    Episode(Uuid),
}

/// Watch/progress snapshot used for conflict detection and undo.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProgressSnapshot {
    pub watched: bool,
    pub position_seconds: Option<i32>,
    pub duration_seconds: Option<i32>,
}

/// Attributes for setting watch state (`set-watch-state`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProgressWrite {
    pub watched: bool,
    pub position_seconds: Option<i32>,
    pub duration_seconds: Option<i32>,
    /// The remote's watch time (`watched-at`), when it sent one.
    pub watched_at: Option<DateTime<Utc>>,
    /// `save_progress`'s `authoritative_watched: true`: write the supplied
    /// watched flag as given, without the 90% auto-mark overriding it.
    pub authoritative_watched: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchWriteStatus {
    Changed,
    AlreadyWatched,
    NotFound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FavoriteResult {
    Changed,
    AlreadyFavorited,
    NotFound,
}

/// A media reference from a shelf/fill pick.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaRef {
    pub media_type: String,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
}

/// Metadata needed by the shelf verifier and confirmation text.
#[derive(Debug, Clone, PartialEq)]
pub struct MetadataSummary {
    pub title: String,
    pub year: Option<i32>,
    pub poster_path: Option<String>,
    pub media_type: String,
    pub content_rating: Option<String>,
    /// The provider ref the metadata was resolved from.
    pub provider: String,
    pub provider_id: String,
    /// Genre names, origin countries and original language, classified as
    /// `RemoteFilter` does for a title outside the library.
    pub genres: Vec<String>,
    pub origin_country: Vec<String>,
    pub original_language: Option<String>,
}

/// A provider-keyed title (`ProviderKey`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProviderKey {
    pub media_type: String,
    pub provider: String,
    pub provider_id: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionSnapshot {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub kind: String,
    pub smart_rules: Option<String>,
    pub is_system: bool,
    pub owner: Uuid,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CollectionInput {
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub kind: Option<String>,
    pub smart_rules: Option<Option<String>>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RequestInput {
    pub media_type: String,
    pub title: String,
    pub year: Option<i32>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestCreateResult {
    Created(Uuid),
    AlreadyRequested,
    AlreadyInLibrary,
}

/// A prepared media-add (relay lookup done before the transaction).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PreparedAdd {
    pub media_type: String,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub poster_path: Option<String>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
    pub metadata_json: Option<String>,
    pub metadata_source: Option<String>,
    /// `Media.AddDefaults.resolve/3`'s result for the adding user and media
    /// type (`PageWrites.prepare("media_add", ...)`): monitored, library path,
    /// quality profile, season monitoring and search-on-add.
    pub defaults: AddDefaults,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaAddResult {
    pub media_item_id: Uuid,
    pub already_in_library: bool,
}

fn unsupported(what: &str) -> PluginError {
    // SIMPLIFIED(plugins): trait defaults keep this fail-closed answer so a
    // test double or extension without real services fails loudly.
    // `DefaultHooks` overrides every production hook through the public slice
    // APIs (data-list pages, watch_history, watch writes, media:add, ...).
    PluginError::new(
        PluginErrorType::Unsupported,
        format!("{what} is not wired to a service API in this build"),
    )
}

fn db_error(e: impl std::fmt::Display) -> PluginError {
    PluginError::internal(e.to_string())
}

fn collections_error(e: mydia_collections::CollectionsError) -> PluginError {
    use mydia_collections::CollectionsError as E;
    match e {
        E::NotFound | E::ItemNotFound | E::MissingItems => PluginError::not_found(e.to_string()),
        E::Unauthorized => PluginError::capability_denied(e.to_string()),
        E::Validation(_) | E::InvalidRules(_) => PluginError::invalid_request(e.to_string()),
        other => PluginError::internal(other.to_string()),
    }
}

fn requests_error(e: mydia_requests::RequestsError) -> PluginError {
    let kind = mydia_core::error::Classify::kind(&e);
    use mydia_core::error::ErrorKind;
    let t = match kind {
        ErrorKind::NotFound => PluginErrorType::NotFound,
        ErrorKind::Forbidden | ErrorKind::Unauthorized => PluginErrorType::CapabilityDenied,
        ErrorKind::Conflict => PluginErrorType::Conflict,
        ErrorKind::Invalid => PluginErrorType::InvalidRequest,
        _ => PluginErrorType::Internal,
    };
    PluginError::new(t, e.to_string())
}

/// The seams the plugin platform needs from the rest of Mydia.
#[async_trait]
pub trait PlatformHooks: Send + Sync {
    async fn media_item_for(
        &self,
        _user: Option<&Principal>,
        _id: Uuid,
    ) -> Result<Option<MediaItemProjection>, PluginError> {
        Ok(None)
    }

    async fn visible_media_item(
        &self,
        _user: &Principal,
        _id: Uuid,
    ) -> Result<Option<MediaItemProjection>, PluginError> {
        Ok(None)
    }

    async fn media_by_external_ids(
        &self,
        _ids: &ExternalIds,
        _kind: Option<&str>,
    ) -> Result<Option<Uuid>, PluginError> {
        Ok(None)
    }

    async fn episode_id(
        &self,
        _show_id: Uuid,
        _season: i32,
        _episode: i32,
    ) -> Result<Option<Uuid>, PluginError> {
        Ok(None)
    }

    /// The show title, season and episode number of `episode_id`, when the
    /// episode exists and `user` may see its show (`content_title/2`).
    async fn episode_label(
        &self,
        _user: &Principal,
        _episode_id: Uuid,
    ) -> Result<Option<EpisodeLabel>, PluginError> {
        Ok(None)
    }

    async fn list_media_items_page(
        &self,
        _user: Option<&Principal>,
        _after: Option<PageCursor>,
        _updated_since: Option<DateTime<Utc>>,
        _limit: usize,
    ) -> Result<Vec<(MediaItemProjection, PageCursor)>, PluginError> {
        Err(unsupported("data-list media_item pagination"))
    }

    async fn list_library_items_page(
        &self,
        _user: Option<&Principal>,
        _after: Option<PageCursor>,
        _updated_since: Option<DateTime<Utc>>,
        _limit: usize,
    ) -> Result<Vec<(LibraryItemProjection, PageCursor)>, PluginError> {
        Err(unsupported("data-list library_item pagination"))
    }

    async fn list_progress_page(
        &self,
        _user_ids: &[Uuid],
        _after: Option<PageCursor>,
        _updated_since: Option<DateTime<Utc>>,
        _limit: usize,
    ) -> Result<Vec<(PlaybackProgressRow, PageCursor)>, PluginError> {
        Err(unsupported("data-list playback_progress pagination"))
    }

    async fn watch_history(
        &self,
        _user_id: Uuid,
        _since: Option<DateTime<Utc>>,
        _limit: usize,
    ) -> Result<Vec<PlaybackProgressRow>, PluginError> {
        Err(unsupported("watch_history list"))
    }

    async fn search_library(
        &self,
        _user: &Principal,
        _query: &str,
        _types: &[String],
        _limit: usize,
    ) -> Result<Vec<SearchHit>, PluginError> {
        Ok(Vec::new())
    }

    async fn search_catalog(
        &self,
        _user: &Principal,
        _query: &str,
        _types: &[String],
        _limit: usize,
    ) -> Result<Vec<SearchHit>, PluginError> {
        Ok(Vec::new())
    }

    async fn list_user_requests(&self, _user: &Principal) -> Result<Vec<RequestRow>, PluginError> {
        Ok(Vec::new())
    }

    async fn list_user_downloads(
        &self,
        _user: &Principal,
    ) -> Result<Vec<DownloadRow>, PluginError> {
        Ok(Vec::new())
    }

    async fn list_user_collections(
        &self,
        _user: &Principal,
    ) -> Result<Vec<CollectionRow>, PluginError> {
        Ok(Vec::new())
    }

    async fn get_progress(
        &self,
        _user_id: Uuid,
        _content: ContentRef,
    ) -> Result<Option<ProgressSnapshot>, PluginError> {
        Ok(None)
    }

    async fn save_progress(
        &self,
        _user_id: Uuid,
        _content: ContentRef,
        _write: &ProgressWrite,
        _origin: &str,
    ) -> Result<(), PluginError> {
        Err(unsupported("playback writes"))
    }

    async fn ensure_watched(
        &self,
        _user_id: Uuid,
        _content: ContentRef,
        _watched_at: Option<DateTime<Utc>>,
        _origin: &str,
    ) -> Result<WatchWriteStatus, PluginError> {
        Err(unsupported("playback writes"))
    }

    async fn delete_progress(
        &self,
        _user_id: Uuid,
        _content: ContentRef,
        _origin: &str,
    ) -> Result<(), PluginError> {
        Err(unsupported("playback writes"))
    }

    async fn is_favorite(
        &self,
        _user: &Principal,
        _media_item_id: Uuid,
    ) -> Result<bool, PluginError> {
        Ok(false)
    }

    async fn add_favorite(
        &self,
        _user: &Principal,
        _media_item_id: Uuid,
    ) -> Result<FavoriteResult, PluginError> {
        Err(unsupported("favorites"))
    }

    async fn remove_favorite(
        &self,
        _user: &Principal,
        _media_item_id: Uuid,
    ) -> Result<(), PluginError> {
        Err(unsupported("favorites"))
    }

    async fn create_collection(
        &self,
        _user: &Principal,
        _input: &CollectionInput,
    ) -> Result<Uuid, PluginError> {
        Err(unsupported("collections"))
    }

    async fn update_collection(
        &self,
        _user: &Principal,
        _id: Uuid,
        _input: &CollectionInput,
    ) -> Result<(), PluginError> {
        Err(unsupported("collections"))
    }

    async fn delete_collection(&self, _user: &Principal, _id: Uuid) -> Result<(), PluginError> {
        Err(unsupported("collections"))
    }

    async fn collection_state(
        &self,
        _user: &Principal,
        _id: Uuid,
    ) -> Result<Option<CollectionSnapshot>, PluginError> {
        Ok(None)
    }

    async fn collection_item_ids(
        &self,
        _user: &Principal,
        _id: Uuid,
    ) -> Result<Vec<Uuid>, PluginError> {
        Ok(Vec::new())
    }

    async fn collection_item_count(
        &self,
        _user: &Principal,
        _id: Uuid,
    ) -> Result<u64, PluginError> {
        Ok(0)
    }

    async fn add_collection_items(
        &self,
        _user: &Principal,
        _id: Uuid,
        _media_item_ids: &[Uuid],
    ) -> Result<usize, PluginError> {
        Err(unsupported("collections"))
    }

    async fn remove_collection_item(
        &self,
        _user: &Principal,
        _id: Uuid,
        _media_item_id: Uuid,
    ) -> Result<(), PluginError> {
        Err(unsupported("collections"))
    }

    async fn create_request(
        &self,
        _user: &Principal,
        _input: &RequestInput,
    ) -> Result<RequestCreateResult, PluginError> {
        Err(unsupported("media requests"))
    }

    async fn cancel_request(
        &self,
        _user: &Principal,
        _request_id: Uuid,
    ) -> Result<(), PluginError> {
        Err(unsupported("media requests"))
    }

    async fn prepare_media_add(
        &self,
        _user: &Principal,
        _media_type: &str,
        _tmdb_id: Option<i32>,
        _tvdb_id: Option<i32>,
    ) -> Result<PreparedAdd, PluginError> {
        Err(unsupported("media:add"))
    }

    async fn execute_media_add(
        &self,
        _user: &Principal,
        _prepared: &PreparedAdd,
    ) -> Result<MediaAddResult, PluginError> {
        Err(unsupported("media:add"))
    }

    /// Whether anything other than `user_id`'s own bookkeeping depends on the
    /// item (`Mydia.Media.in_use?/2`), before a page `media:add` write is
    /// undone.
    async fn media_item_in_use(
        &self,
        _user_id: Uuid,
        _media_item_id: Uuid,
    ) -> Result<bool, PluginError> {
        Err(unsupported("media:add undo"))
    }

    /// Deletes the item a page `media:add` write created
    /// (`Mydia.Media.delete_media_item/3` with `delete_files: false`).
    async fn delete_media_item(&self, _media_item_id: Uuid) -> Result<(), PluginError> {
        Err(unsupported("media:add undo"))
    }

    async fn resolve_metadata(
        &self,
        _target: &MediaRef,
    ) -> Result<Option<MetadataSummary>, PluginError> {
        Ok(None)
    }

    async fn metadata_allowed(
        &self,
        _user: &Principal,
        _summary: &MetadataSummary,
    ) -> Result<bool, PluginError> {
        Ok(true)
    }

    async fn owned_external_keys(&self) -> Result<HashSet<ProviderKey>, PluginError> {
        Ok(HashSet::new())
    }

    async fn outstanding_request_keys(&self) -> Result<HashSet<ProviderKey>, PluginError> {
        Ok(HashSet::new())
    }

    /// Transaction-joining variants of the page-write hooks. A write and its
    /// journal entry share one database transaction, so each of these runs on
    /// the caller's `txn`. The defaults call the non-transactional method,
    /// for doubles that hold no database state.
    async fn get_progress_in(
        &self,
        _txn: &DatabaseTransaction,
        user_id: Uuid,
        content: ContentRef,
    ) -> Result<Option<ProgressSnapshot>, PluginError> {
        self.get_progress(user_id, content).await
    }

    async fn save_progress_in(
        &self,
        _txn: &DatabaseTransaction,
        user_id: Uuid,
        content: ContentRef,
        write: &ProgressWrite,
        origin: &str,
    ) -> Result<(), PluginError> {
        self.save_progress(user_id, content, write, origin).await
    }

    async fn ensure_watched_in(
        &self,
        _txn: &DatabaseTransaction,
        user_id: Uuid,
        content: ContentRef,
        watched_at: Option<DateTime<Utc>>,
        origin: &str,
    ) -> Result<WatchWriteStatus, PluginError> {
        self.ensure_watched(user_id, content, watched_at, origin)
            .await
    }

    async fn delete_progress_in(
        &self,
        _txn: &DatabaseTransaction,
        user_id: Uuid,
        content: ContentRef,
        origin: &str,
    ) -> Result<(), PluginError> {
        self.delete_progress(user_id, content, origin).await
    }

    async fn visible_item_ids_in(
        &self,
        _txn: &DatabaseTransaction,
        user: &Principal,
        ids: &[Uuid],
    ) -> Result<Vec<Uuid>, PluginError> {
        let mut visible = Vec::new();
        for id in ids {
            if self.visible_media_item(user, *id).await?.is_some() {
                visible.push(*id);
            }
        }
        Ok(visible)
    }

    async fn add_favorite_in(
        &self,
        _txn: &DatabaseTransaction,
        user: &Principal,
        media_item_id: Uuid,
    ) -> Result<FavoriteResult, PluginError> {
        self.add_favorite(user, media_item_id).await
    }

    async fn create_collection_in(
        &self,
        _txn: &DatabaseTransaction,
        user: &Principal,
        input: &CollectionInput,
    ) -> Result<Uuid, PluginError> {
        self.create_collection(user, input).await
    }

    async fn update_collection_in(
        &self,
        _txn: &DatabaseTransaction,
        user: &Principal,
        id: Uuid,
        input: &CollectionInput,
    ) -> Result<(), PluginError> {
        self.update_collection(user, id, input).await
    }

    async fn collection_state_in(
        &self,
        _txn: &DatabaseTransaction,
        user: &Principal,
        id: Uuid,
    ) -> Result<Option<CollectionSnapshot>, PluginError> {
        self.collection_state(user, id).await
    }

    async fn collection_item_ids_in(
        &self,
        _txn: &DatabaseTransaction,
        user: &Principal,
        id: Uuid,
    ) -> Result<Vec<Uuid>, PluginError> {
        self.collection_item_ids(user, id).await
    }

    async fn add_collection_items_in(
        &self,
        _txn: &DatabaseTransaction,
        user: &Principal,
        id: Uuid,
        media_item_ids: &[Uuid],
    ) -> Result<usize, PluginError> {
        self.add_collection_items(user, id, media_item_ids).await
    }

    async fn remove_collection_item_in(
        &self,
        _txn: &DatabaseTransaction,
        user: &Principal,
        id: Uuid,
        media_item_id: Uuid,
    ) -> Result<(), PluginError> {
        self.remove_collection_item(user, id, media_item_id).await
    }

    async fn create_request_in(
        &self,
        _txn: &DatabaseTransaction,
        user: &Principal,
        input: &RequestInput,
    ) -> Result<RequestCreateResult, PluginError> {
        self.create_request(user, input).await
    }

    async fn execute_media_add_in(
        &self,
        _txn: &DatabaseTransaction,
        user: &Principal,
        prepared: &PreparedAdd,
    ) -> Result<MediaAddResult, PluginError> {
        self.execute_media_add(user, prepared).await
    }
}

/// The `library` slice's `LibraryPathDirectory` hook over the settings
/// slice's public `LibraryPaths` API, so the plugin add path resolves the
/// same default library the server's `Library::from_state` would
/// (`Media.AddDefaults.resolve/3`'s library layers).
struct PluginLibraryPaths {
    paths: mydia_settings::LibraryPaths,
}

fn library_path_data(v: mydia_settings::LibraryPathView) -> LibraryPathData {
    LibraryPathData {
        id: v.id,
        path: v.path,
        r#type: v.r#type,
        monitored: v.monitored,
        scan_interval: v.scan_interval,
        last_scan_at: v.last_scan_at,
        auto_organize: v.auto_organize,
        auto_import: v.auto_import,
        write_nfo: v.write_nfo,
        auto_rename: v.auto_rename,
        tv_metadata_source: Some(v.tv_metadata_source),
    }
}

impl PluginLibraryPaths {
    fn new(
        db: Db,
        config: ConfigHandle,
        events: EventBus,
        clock: std::sync::Arc<dyn Clock>,
    ) -> Self {
        Self {
            paths: mydia_settings::LibraryPaths::new(db, config, events, clock),
        }
    }
}

#[async_trait]
impl LibraryPathDirectory for PluginLibraryPaths {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self
            .paths
            .list()
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(library_path_data)
            .collect())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self
            .paths
            .get(id)
            .await
            .map_err(|e| e.to_string())?
            .map(library_path_data))
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(self
            .paths
            .roots(ids)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .collect())
    }

    async fn roots_in(
        &self,
        txn: &DatabaseTransaction,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, String> {
        Ok(self
            .paths
            .roots_in(txn, ids)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .collect())
    }

    async fn all_roots(&self) -> Result<Vec<(Uuid, String)>, String> {
        self.paths.all_roots().await.map_err(|e| e.to_string())
    }

    async fn disabled(&self, id: &str) -> Result<bool, String> {
        self.paths.is_disabled(id).await.map_err(|e| e.to_string())
    }

    async fn default_path(&self, kind: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self
            .paths
            .default_for(kind)
            .await
            .map_err(|e| e.to_string())?
            .map(library_path_data))
    }

    async fn category_paths(
        &self,
        id: &str,
    ) -> Result<std::collections::BTreeMap<String, String>, String> {
        self.paths
            .category_paths(id)
            .await
            .map_err(|e| e.to_string())
    }

    async fn display_name(&self, id: &str) -> Result<Option<String>, String> {
        self.paths.display_name(id).await.map_err(|e| e.to_string())
    }

    async fn record_scan(&self, id: Uuid, record: ScanRecord) -> Result<(), String> {
        self.paths
            .record_scan(id, record.status, record.error, record.at)
            .await
            .map_err(|e| e.to_string())
    }
}

/// `library`'s `AddPreferences` hook (the user's `add_*` preferences) over
/// the accounts slice's public `preferences/1`, as `library_api` provides it.
struct PluginAddPreferences {
    accounts: Accounts,
}

impl PluginAddPreferences {
    fn new(db: Db, clock: std::sync::Arc<dyn Clock>, events: EventBus) -> Self {
        Self {
            accounts: Accounts::new(db, clock, events),
        }
    }
}

#[async_trait]
impl AddPreferences for PluginAddPreferences {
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

/// `library`'s `RequestAutoApprover` hook (`Media.Items.create_media_item/3`
/// auto-approving pending requests for a new item) over the requests slice's
/// public service API.
struct PluginRequestAutoApprover {
    db: Db,
    clock: std::sync::Arc<dyn Clock>,
    events: EventBus,
}

impl PluginRequestAutoApprover {
    fn new(db: Db, clock: std::sync::Arc<dyn Clock>, events: EventBus) -> Self {
        Self { db, clock, events }
    }
}

#[async_trait]
impl RequestAutoApprover for PluginRequestAutoApprover {
    async fn auto_approve(
        &self,
        media_type: &str,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
        media_item_id: Uuid,
        approved_by: Option<Uuid>,
    ) -> Result<usize, String> {
        let media_type = match media_type {
            "movie" => RequestMediaType::Movie,
            "tv_show" => RequestMediaType::TvShow,
            other => return Err(format!("unknown media type {other}")),
        };
        let service =
            RequestsService::new(self.db.clone(), self.clock.clone(), self.events.clone());
        let approved = service
            .auto_approve_matching_requests(
                media_type,
                tmdb_id,
                tvdb_id,
                media_item_id,
                approved_by,
                None,
                None,
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok(approved.len())
    }

    async fn requested_by_others(
        &self,
        user_id: Uuid,
        media_item_id: Uuid,
    ) -> Result<bool, String> {
        RequestsService::new(self.db.clone(), self.clock.clone(), self.events.clone())
            .referenced_by_other_users(user_id, media_item_id)
            .await
            .map_err(|error| error.to_string())
    }

    #[allow(
        clippy::similar_names,
        reason = "TMDB and TVDB provider ids are distinct"
    )]
    async fn auto_approve_in(
        &self,
        txn: &DatabaseTransaction,
        media_type: &str,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
        media_item_id: Uuid,
        approved_by: Option<Uuid>,
    ) -> Result<usize, String> {
        let media_type = match media_type {
            "movie" => RequestMediaType::Movie,
            "tv_show" => RequestMediaType::TvShow,
            other => return Err(format!("unknown media type {other}")),
        };
        let service =
            RequestsService::new(self.db.clone(), self.clock.clone(), self.events.clone());
        let approved = service
            .auto_approve_matching_requests_in(
                txn,
                media_type,
                tmdb_id,
                tvdb_id,
                media_item_id,
                approved_by,
                None,
                None,
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok(approved.len())
    }
}

/// `library`'s `WatchState` hook over the streaming slice's public
/// `Playback`, as `streaming` provides it.
struct PluginWatchState {
    playback: Playback,
}

#[async_trait]
impl WatchState for PluginWatchState {
    async fn progress(
        &self,
        user: &Principal,
        keys: &[ItemKey],
    ) -> Result<HashMap<ItemKey, ProgressData>, String> {
        self.playback
            .progress_for(user.user_id, keys)
            .await
            .map_err(|e| e.to_string())
    }

    async fn progress_by_others(
        &self,
        user_id: Uuid,
        media_item_id: Uuid,
        episode_ids: &[Uuid],
    ) -> Result<bool, String> {
        self.playback
            .has_progress_by_others(user_id, media_item_id, episode_ids)
            .await
            .map_err(|e| e.to_string())
    }
}

/// `library`'s `FavoriteState` hook over the collections slice's public
/// `Collections`, as `collections` provides it.
struct PluginFavoriteState {
    collections: Collections,
}

#[async_trait]
impl FavoriteState for PluginFavoriteState {
    async fn is_favorite(
        &self,
        user: &Principal,
        media_item_ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, String> {
        self.collections
            .favorited(user, media_item_ids)
            .await
            .map_err(|e| e.to_string())
    }

    async fn in_other_users_collection(
        &self,
        user_id: Uuid,
        media_item_id: Uuid,
    ) -> Result<bool, String> {
        self.collections
            .referenced_by_other_users(user_id, media_item_id)
            .await
            .map_err(|e| e.to_string())
    }
}

/// Default hook implementation over the public service APIs.
#[derive(Clone)]
pub struct DefaultHooks {
    db: Db,
    clock: std::sync::Arc<dyn Clock>,
    events: EventBus,
    config: ConfigHandle,
}

impl DefaultHooks {
    pub fn new(
        db: Db,
        clock: std::sync::Arc<dyn Clock>,
        events: EventBus,
        config: ConfigHandle,
    ) -> Self {
        Self {
            db,
            clock,
            events,
            config,
        }
    }

    fn library(&self) -> Library {
        // `Media.AddDefaults.resolve` reads the stored library paths, the
        // instance config and the user's `add_*` preferences; attach the same
        // `LibraryPathDirectory` and `AddPreferences` hooks the server's
        // `Library::from_state` picks up.
        let paths: std::sync::Arc<dyn LibraryPathDirectory> =
            std::sync::Arc::new(PluginLibraryPaths::new(
                self.db.clone(),
                self.config.clone(),
                self.events.clone(),
                self.clock.clone(),
            ));
        let prefs: std::sync::Arc<dyn AddPreferences> = std::sync::Arc::new(
            PluginAddPreferences::new(self.db.clone(), self.clock.clone(), self.events.clone()),
        );
        let approver: std::sync::Arc<dyn RequestAutoApprover> =
            std::sync::Arc::new(PluginRequestAutoApprover::new(
                self.db.clone(),
                self.clock.clone(),
                self.events.clone(),
            ));
        let base = Library::from_parts(
            self.db.clone(),
            self.clock.clone(),
            self.events.clone(),
            &self.config,
        )
        .with_library_paths(paths)
        .with_add_preferences(prefs)
        .with_request_auto_approver(approver);
        let collections = Collections::new(self.db.clone(), self.clock.clone(), base.clone());
        base.with_download_activity(std::sync::Arc::new(DownloadsActivity::new(self.db.clone())))
            .with_watch_state(std::sync::Arc::new(PluginWatchState {
                playback: self.playback(),
            }))
            .with_favorite_state(std::sync::Arc::new(PluginFavoriteState { collections }))
    }

    fn jobs(&self) -> mydia_jobs::Jobs {
        mydia_jobs::Jobs::new(self.db.clone(), self.clock.clone())
    }

    /// `Mydia.Search.maybe_queue_search/2` for one new item: `MovieSearch` in
    /// `specific` mode or `TVShowSearch` in `show` mode, both with
    /// `bypass_delay`, as `Search.auto_search_job/2` builds them.
    async fn queue_movie_or_show_search(
        &self,
        media_item_id: Uuid,
        is_show: bool,
    ) -> Result<mydia_jobs::Inserted, mydia_jobs::JobsError> {
        let id = media_item_id.to_string();
        let job = if is_show {
            mydia_indexers::jobs::TV_SHOW_SEARCH.new_job(serde_json::json!({
                "mode": "show",
                "media_item_id": id,
                "bypass_delay": true,
            }))
        } else {
            mydia_indexers::jobs::MOVIE_SEARCH.new_job(serde_json::json!({
                "mode": "specific",
                "media_item_id": id,
                "bypass_delay": true,
            }))
        };
        self.jobs().insert(job).await
    }

    fn collections(&self) -> Collections {
        Collections::new(self.db.clone(), self.clock.clone(), self.library())
    }

    fn requests(&self) -> RequestsService {
        RequestsService::new(self.db.clone(), self.clock.clone(), self.events.clone())
    }

    fn metadata(&self) -> Metadata {
        Metadata::new(self.db.clone(), self.clock.clone(), self.config.clone())
    }

    fn playback(&self) -> Playback {
        Playback::new(self.db.clone(), self.events.clone(), self.clock.clone())
    }
}

fn item_key(content: ContentRef) -> ItemKey {
    match content {
        ContentRef::Movie(id) => ItemKey::Movie(id),
        ContentRef::Episode(id) => ItemKey::Episode(id),
    }
}

#[async_trait]
impl PlatformHooks for DefaultHooks {
    async fn media_item_for(
        &self,
        user: Option<&Principal>,
        id: Uuid,
    ) -> Result<Option<MediaItemProjection>, PluginError> {
        let principal = user.cloned().unwrap_or_else(system_principal);
        match self.library().detail(&principal, id).await {
            Ok(detail) => Ok(Some(MediaItemProjection::from_detail(&detail))),
            Err(mydia_library::LibraryError::NotFound) => Ok(None),
            Err(e) => Err(PluginError::internal(e.to_string())),
        }
    }

    async fn visible_media_item(
        &self,
        user: &Principal,
        id: Uuid,
    ) -> Result<Option<MediaItemProjection>, PluginError> {
        self.media_item_for(Some(user), id).await
    }

    async fn media_by_external_ids(
        &self,
        ids: &ExternalIds,
        kind: Option<&str>,
    ) -> Result<Option<Uuid>, PluginError> {
        let library = self.library();
        // Ordered candidates: imdb -> tvdb -> tmdb (find_by_external_ids).
        if let Some(imdb) = ids.imdb.as_deref().filter(|s| !s.is_empty()) {
            let ext = ExternalId::Imdb(imdb.to_owned());
            if let Some(id) = library
                .find_by_external_id(&ext, kind)
                .await
                .map_err(db_error)?
            {
                return Ok(Some(id));
            }
        }
        if let Some(tvdb) = ids.tvdb {
            let ext = ExternalId::Tvdb(tvdb);
            if let Some(id) = library
                .find_by_external_id(&ext, kind)
                .await
                .map_err(db_error)?
            {
                return Ok(Some(id));
            }
        }
        if let Some(tmdb) = ids.tmdb {
            let ext = ExternalId::Tmdb(tmdb);
            if let Some(id) = library
                .find_by_external_id(&ext, kind)
                .await
                .map_err(db_error)?
            {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    async fn episode_id(
        &self,
        show_id: Uuid,
        season: i32,
        episode: i32,
    ) -> Result<Option<Uuid>, PluginError> {
        let principal = system_principal();
        let episodes = self
            .library()
            .episodes_of(&principal, show_id)
            .await
            .map_err(db_error)?;
        Ok(episodes
            .into_iter()
            .find(|e| e.season_number == season && e.episode_number == episode)
            .map(|e| e.id.0))
    }

    async fn episode_label(
        &self,
        user: &Principal,
        episode_id: Uuid,
    ) -> Result<Option<EpisodeLabel>, PluginError> {
        let episodes = self
            .library()
            .episodes_by_id(&[episode_id])
            .await
            .map_err(db_error)?;
        let Some(episode) = episodes.into_iter().next().map(|(_, e)| e) else {
            return Ok(None);
        };
        let Some(show) = self
            .media_item_for(Some(user), episode.media_item_id.0)
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(EpisodeLabel {
            show_title: show.title,
            season_number: episode.season_number,
            episode_number: episode.episode_number,
        }))
    }

    async fn list_media_items_page(
        &self,
        user: Option<&Principal>,
        after: Option<PageCursor>,
        updated_since: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<(MediaItemProjection, PageCursor)>, PluginError> {
        let after = after.map(|cursor| (cursor.updated_at, cursor.id));
        let rows = self
            .library()
            .list_items_page(user, after, updated_since, limit)
            .await
            .map_err(db_error)?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let cursor = PageCursor {
                    updated_at: row.updated_at,
                    id: row.id,
                };
                (MediaItemProjection::from_page_row(row), cursor)
            })
            .collect())
    }

    async fn list_library_items_page(
        &self,
        user: Option<&Principal>,
        after: Option<PageCursor>,
        updated_since: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<(LibraryItemProjection, PageCursor)>, PluginError> {
        let after = after.map(|cursor| (cursor.updated_at, cursor.id));
        let rows = self
            .library()
            .list_library_items_page(user, after, updated_since, limit)
            .await
            .map_err(db_error)?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let cursor = PageCursor {
                    updated_at: row.updated_at,
                    id: row.id,
                };
                (
                    LibraryItemProjection {
                        id: row.id,
                        item_type: row.item_type,
                        title: row.title,
                        year: row.year,
                        tmdb_id: row.tmdb_id,
                        tvdb_id: row.tvdb_id,
                        imdb_id: row.imdb_id,
                        owned: row.owned,
                        updated_at: row.updated_at,
                    },
                    cursor,
                )
            })
            .collect())
    }

    async fn list_progress_page(
        &self,
        user_ids: &[Uuid],
        after: Option<PageCursor>,
        updated_since: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<(PlaybackProgressRow, PageCursor)>, PluginError> {
        // `HostFunctions.data_list` `playback_progress`: consent-scoped user
        // ids (connected users outside a page, the acting user inside one)
        // and a `(updated_at, id)` keyset page.
        let after = after.map(|cursor| (cursor.updated_at, cursor.id));
        let rows = self
            .playback()
            .list_user_progress_page(user_ids, after, updated_since, limit)
            .await
            .map_err(|e| PluginError::internal(e.to_string()))?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let cursor = PageCursor {
                    updated_at: row.updated_at,
                    id: row.id,
                };
                (PlaybackProgressRow::from_page_row(row), cursor)
            })
            .collect())
    }

    async fn watch_history(
        &self,
        user_id: Uuid,
        since: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<PlaybackProgressRow>, PluginError> {
        // `PageReads.watch_history/4`: the acting user's watches newest
        // first; an episode row's media-item-id is its show's id.
        let rows = self
            .playback()
            .list_user_history(user_id, since, limit)
            .await
            .map_err(|e| PluginError::internal(e.to_string()))?;
        Ok(rows
            .into_iter()
            .map(PlaybackProgressRow::from_page_row)
            .collect())
    }

    async fn search_library(
        &self,
        user: &Principal,
        query: &str,
        types: &[String],
        limit: usize,
    ) -> Result<Vec<SearchHit>, PluginError> {
        let Some(normalized) = mydia_library::search::normalize(query) else {
            return Ok(Vec::new());
        };
        let kinds: Vec<SearchKind> = if types.is_empty() {
            vec![SearchKind::Movie, SearchKind::TvShow]
        } else {
            types
                .iter()
                .filter_map(|t| match t.as_str() {
                    "movie" => Some(SearchKind::Movie),
                    "tv_show" => Some(SearchKind::TvShow),
                    _ => None,
                })
                .collect()
        };
        let sections = self
            .library()
            .search(user, &normalized, &kinds, limit as u64)
            .await
            .map_err(db_error)?;
        let mut hits = Vec::new();
        for section in sections {
            for r in section.results {
                hits.push(library_hit(r));
            }
        }
        hits.truncate(limit);
        Ok(hits)
    }

    async fn search_catalog(
        &self,
        user: &Principal,
        query: &str,
        types: &[String],
        limit: usize,
    ) -> Result<Vec<SearchHit>, PluginError> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let kinds = if types.is_empty() {
            vec!["movie", "tv_show"]
        } else {
            types.iter().map(String::as_str).collect::<Vec<_>>()
        };
        let metadata = self.metadata();
        let restricted = !user.restrictions.is_unrestricted();
        let mut hits = Vec::new();
        let mut any_ok = false;
        // A restricted user's first page can be entirely hidden while later
        // pages hold visible titles, so keep paging (up to three pages) until
        // `limit` visible results are collected or a page comes back empty.
        const MAX_PAGES: u32 = 3;
        for kind in &kinds {
            let media_type = match *kind {
                "movie" => MediaKind::Movie,
                "tv_show" => MediaKind::TvShow,
                _ => continue,
            };
            let mut visible_count = 0usize;
            let mut page = 1u32;
            loop {
                let opts = SearchOptions {
                    media_type: Some(media_type),
                    page: (page > 1).then_some(page),
                    ..SearchOptions::default()
                };
                let results = match metadata.search(query, &opts).await {
                    Ok(results) => results,
                    Err(_) => break,
                };
                if page == 1 {
                    any_ok = true;
                }
                let last_page_empty = results.is_empty();
                let visible = metadata.filter_results(results, &user.restrictions).await;
                for r in visible {
                    visible_count += 1;
                    let id = r.provider_id.parse::<i32>().ok();
                    let (tmdb, tvdb) = if r.provider == Provider::Tvdb {
                        (None, id)
                    } else {
                        (id, None)
                    };
                    hits.push(SearchHit {
                        kind: "catalog".to_owned(),
                        item_type: media_type.as_str().to_owned(),
                        title: r
                            .title
                            .clone()
                            .or_else(|| r.name.clone())
                            .unwrap_or_default(),
                        year: r.year,
                        media_item_id: None,
                        tmdb_id: tmdb,
                        tvdb_id: tvdb,
                        poster_path: r.poster_path.clone(),
                        overview: r.overview.clone(),
                        vote_count: r.vote_count,
                    });
                }
                if !restricted || visible_count >= limit || last_page_empty || page >= MAX_PAGES {
                    break;
                }
                page += 1;
            }
        }
        if !any_ok && !kinds.is_empty() {
            return Err(PluginError::new(
                PluginErrorType::NetworkError,
                "catalog search is unavailable",
            ));
        }
        hits.truncate(limit);
        Ok(hits)
    }

    async fn list_user_requests(&self, user: &Principal) -> Result<Vec<RequestRow>, PluginError> {
        let views = self
            .requests()
            .list_for_user(user, None)
            .await
            .map_err(requests_error)?;
        Ok(views.into_iter().map(request_row).collect())
    }

    async fn list_user_downloads(&self, user: &Principal) -> Result<Vec<DownloadRow>, PluginError> {
        // `Downloads.list_active_downloads/0` (filter `active`) with live
        // client status; the user's own requests scope the rows, whatever
        // their status.
        let views = self
            .requests()
            .list_all(None, Some(user.user_id))
            .await
            .map_err(requests_error)?;
        let requested: HashSet<Uuid> = views.iter().filter_map(|r| r.media_item_id).collect();
        if requested.is_empty() {
            return Ok(Vec::new());
        }
        let downloads = Downloads::new(
            self.db.clone(),
            self.config.clone(),
            self.clock.clone(),
            self.events.clone(),
        );
        let rows = downloads
            .list_downloads_with_status(&ListDownloads {
                filter: Some("active".to_owned()),
                ..ListDownloads::default()
            })
            .await
            .map_err(|e| PluginError::internal(e.to_string()))?;
        let library = self.library();
        let mut out = Vec::new();
        for row in rows {
            let mut matches = row.media_item_id.is_some_and(|id| requested.contains(&id));
            if !matches
                && let Some(episode_id) = row.episode_id
                && let Ok(Some(show_id)) = library.episode_show(episode_id).await
            {
                matches = requested.contains(&show_id);
            }
            if !matches {
                continue;
            }
            out.push(DownloadRow {
                id: row.id,
                title: row.title,
                status: row.status,
                progress: Some(row.progress),
                eta_seconds: row.eta,
            });
        }
        Ok(out)
    }

    async fn list_user_collections(
        &self,
        user: &Principal,
    ) -> Result<Vec<CollectionRow>, PluginError> {
        // `Collections.list_collections(user, include_shared: false)`: the
        // user's own collections, system ones such as Favorites included.
        let views = self
            .collections()
            .list_owned(user)
            .await
            .map_err(collections_error)?;
        Ok(views
            .into_iter()
            .map(|v| CollectionRow {
                id: v.id,
                name: v.name,
                kind: v.kind,
                item_count: v.item_count,
                is_system: v.is_system,
                updated_at: Some(v.updated_at),
            })
            .collect())
    }

    async fn get_progress(
        &self,
        user_id: Uuid,
        content: ContentRef,
    ) -> Result<Option<ProgressSnapshot>, PluginError> {
        let row = self
            .playback()
            .get(user_id, item_key(content))
            .await
            .map_err(|e| PluginError::internal(e.to_string()))?;
        Ok(row.map(|r| ProgressSnapshot {
            watched: r.watched == Some(true),
            position_seconds: Some(r.position_seconds),
            duration_seconds: Some(r.duration_seconds),
        }))
    }

    async fn save_progress(
        &self,
        user_id: Uuid,
        content: ContentRef,
        write: &ProgressWrite,
        origin: &str,
    ) -> Result<(), PluginError> {
        let playback = self.playback();
        let key = item_key(content);
        if let Some(position) = write.position_seconds {
            let duration = write.duration_seconds.unwrap_or(1).max(1);
            if write.authoritative_watched {
                // `apply_watch_state/5` and `PageWrites.write_watch/4`: a
                // present position is authoritative, so `watched: false`
                // clears a watched row and `watched-at` stamps
                // `last_watched_at`.
                playback
                    .save_authoritative(
                        user_id,
                        key,
                        position,
                        duration,
                        write.watched,
                        write.watched_at,
                        origin,
                    )
                    .await
                    .map_err(|e| PluginError::invalid_request(e.to_string()))?;
            } else {
                playback
                    .update(
                        user_id,
                        key,
                        Attr::Int(i64::from(position)),
                        Attr::Int(i64::from(duration)),
                        origin,
                    )
                    .await
                    .map_err(|e| PluginError::invalid_request(e.to_string()))?;
                if write.watched {
                    playback
                        .mark_watched(user_id, key, origin)
                        .await
                        .map_err(|e| PluginError::internal(e.to_string()))?;
                }
            }
            Ok(())
        } else if write.watched {
            match self
                .ensure_watched(user_id, content, write.watched_at, origin)
                .await?
            {
                WatchWriteStatus::NotFound => Err(PluginError::not_found("no progress row")),
                _ => Ok(()),
            }
        } else {
            match playback.mark_unwatched(user_id, key, origin).await {
                Ok(()) => Ok(()),
                Err(mydia_streaming::playback::PlaybackError::NotFound) => {
                    Err(PluginError::not_found("no progress row"))
                }
                Err(e) => Err(PluginError::internal(e.to_string())),
            }
        }
    }

    async fn ensure_watched(
        &self,
        user_id: Uuid,
        content: ContentRef,
        watched_at: Option<DateTime<Utc>>,
        origin: &str,
    ) -> Result<WatchWriteStatus, PluginError> {
        let playback = self.playback();
        let key = item_key(content);
        if let Some(row) = playback
            .get(user_id, key)
            .await
            .map_err(|e| PluginError::internal(e.to_string()))?
            && row.watched == Some(true)
        {
            return Ok(WatchWriteStatus::AlreadyWatched);
        }
        // `Playback.ensure_watched/3`: a new row is written watched with the
        // supplied `watched-at` (else now); an existing unwatched row is
        // marked watched the player way, stamping now.
        playback
            .ensure_watched_at(user_id, key, watched_at, origin)
            .await
            .map_err(|e| PluginError::internal(e.to_string()))?;
        Ok(WatchWriteStatus::Changed)
    }

    async fn delete_progress(
        &self,
        user_id: Uuid,
        content: ContentRef,
        origin: &str,
    ) -> Result<(), PluginError> {
        match self
            .playback()
            .mark_unwatched(user_id, item_key(content), origin)
            .await
        {
            Ok(()) => Ok(()),
            Err(e) => {
                let msg = e.to_string();
                if msg.to_ascii_lowercase().contains("not found") {
                    Err(PluginError::not_found("no progress row"))
                } else {
                    Err(PluginError::internal(msg))
                }
            }
        }
    }

    async fn is_favorite(
        &self,
        user: &Principal,
        media_item_id: Uuid,
    ) -> Result<bool, PluginError> {
        let favs = self
            .collections()
            .favorited(user, &[media_item_id])
            .await
            .map_err(collections_error)?;
        Ok(favs.contains(&media_item_id))
    }

    async fn add_favorite(
        &self,
        user: &Principal,
        media_item_id: Uuid,
    ) -> Result<FavoriteResult, PluginError> {
        let collections = self.collections();
        if self
            .library()
            .visible_item_ids(user, &[media_item_id])
            .await
            .map_err(db_error)?
            .is_empty()
        {
            return Ok(FavoriteResult::NotFound);
        }
        if collections
            .favorited(user, &[media_item_id])
            .await
            .map_err(collections_error)?
            .contains(&media_item_id)
        {
            return Ok(FavoriteResult::AlreadyFavorited);
        }
        let now_fav = collections
            .toggle_favorite(user, media_item_id)
            .await
            .map_err(collections_error)?;
        Ok(if now_fav {
            FavoriteResult::Changed
        } else {
            FavoriteResult::AlreadyFavorited
        })
    }

    async fn remove_favorite(
        &self,
        user: &Principal,
        media_item_id: Uuid,
    ) -> Result<(), PluginError> {
        let collections = self.collections();
        if !collections
            .favorited(user, &[media_item_id])
            .await
            .map_err(collections_error)?
            .contains(&media_item_id)
        {
            return Err(PluginError::conflict("not a favorite"));
        }
        collections
            .toggle_favorite(user, media_item_id)
            .await
            .map_err(collections_error)?;
        Ok(())
    }

    async fn create_collection(
        &self,
        user: &Principal,
        input: &CollectionInput,
    ) -> Result<Uuid, PluginError> {
        let attrs = collection_attrs(input, true);
        let view = self
            .collections()
            .create(user, attrs)
            .await
            .map_err(collections_error)?;
        Ok(view.id)
    }

    async fn update_collection(
        &self,
        user: &Principal,
        id: Uuid,
        input: &CollectionInput,
    ) -> Result<(), PluginError> {
        let attrs = collection_attrs(input, false);
        self.collections()
            .update(user, id, attrs)
            .await
            .map_err(collections_error)?;
        Ok(())
    }

    async fn delete_collection(&self, user: &Principal, id: Uuid) -> Result<(), PluginError> {
        self.collections()
            .delete(user, id)
            .await
            .map_err(collections_error)
    }

    async fn collection_state(
        &self,
        user: &Principal,
        id: Uuid,
    ) -> Result<Option<CollectionSnapshot>, PluginError> {
        let view = self
            .collections()
            .get(user, id)
            .await
            .map_err(collections_error)?;
        Ok(view.map(|v| CollectionSnapshot {
            id: v.id,
            name: v.name,
            description: v.description,
            kind: v.kind,
            smart_rules: v.smart_rules,
            is_system: v.is_system,
            owner: v.owner,
        }))
    }

    async fn collection_item_ids(
        &self,
        user: &Principal,
        id: Uuid,
    ) -> Result<Vec<Uuid>, PluginError> {
        self.collections()
            .items(user, id, usize::MAX, 0)
            .await
            .map_err(collections_error)
    }

    async fn collection_item_count(&self, user: &Principal, id: Uuid) -> Result<u64, PluginError> {
        let view = self
            .collections()
            .get(user, id)
            .await
            .map_err(collections_error)?
            .ok_or_else(|| PluginError::not_found("collection not found"))?;
        Ok(view.item_count)
    }

    async fn add_collection_items(
        &self,
        user: &Principal,
        id: Uuid,
        media_item_ids: &[Uuid],
    ) -> Result<usize, PluginError> {
        let added = self
            .collections()
            .add_items(user, id, media_item_ids)
            .await
            .map_err(collections_error)?;
        Ok(usize::try_from(added).unwrap_or(usize::MAX))
    }

    async fn remove_collection_item(
        &self,
        user: &Principal,
        id: Uuid,
        media_item_id: Uuid,
    ) -> Result<(), PluginError> {
        self.collections()
            .remove_item(user, id, media_item_id)
            .await
            .map_err(collections_error)
    }

    async fn create_request(
        &self,
        user: &Principal,
        input: &RequestInput,
    ) -> Result<RequestCreateResult, PluginError> {
        let media_type = match input.media_type.as_str() {
            "movie" => RequestMediaType::Movie,
            "tv_show" => RequestMediaType::TvShow,
            other => {
                return Err(PluginError::invalid_request(format!(
                    "unknown media type {other}"
                )));
            }
        };
        let req = CreateRequestInput {
            media_type,
            title: input.title.clone(),
            original_title: None,
            year: input.year,
            tmdb_id: input.tmdb_id,
            tvdb_id: input.tvdb_id,
            imdb_id: None,
            poster_path: None,
            requester_notes: None,
        };
        match self.requests().create_request(user, req).await {
            Ok(view) => Ok(RequestCreateResult::Created(view.id)),
            Err(e) => {
                let msg = e.to_string();
                if msg.contains("already requested") || msg.contains("duplicate") {
                    Ok(RequestCreateResult::AlreadyRequested)
                } else if msg.contains("already") {
                    Ok(RequestCreateResult::AlreadyInLibrary)
                } else {
                    Err(requests_error(e))
                }
            }
        }
    }

    async fn cancel_request(&self, user: &Principal, request_id: Uuid) -> Result<(), PluginError> {
        self.requests()
            .cancel_request(user, request_id)
            .await
            .map_err(requests_error)
    }

    async fn prepare_media_add(
        &self,
        user: &Principal,
        media_type: &str,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
    ) -> Result<PreparedAdd, PluginError> {
        // `PageWrites.prepare("media_add", ...)`: the relay lookup and
        // `Media.AddDefaults.resolve/3` happen before the write transaction.
        let kind = match media_type {
            "movie" => MediaKind::Movie,
            "tv_show" => MediaKind::TvShow,
            other => {
                return Err(PluginError::invalid_request(format!(
                    "media-add: unknown media type {other}"
                )));
            }
        };
        let reference = match kind {
            MediaKind::Movie => tmdb_id.map(|id| Ref::tmdb(i64::from(id))).ok_or_else(|| {
                PluginError::invalid_request("media-add: tmdb-id required for a movie")
            })?,
            MediaKind::TvShow => match (tvdb_id, tmdb_id) {
                (Some(id), _) => Ref::tvdb(i64::from(id)),
                (_, Some(id)) => Ref::tmdb(i64::from(id)),
                _ => {
                    return Err(PluginError::invalid_request(
                        "media-add: tvdb-id or tmdb-id required",
                    ));
                }
            },
        };
        let library = self.library();
        let metadata = self.metadata();
        let lookup = MetadataLookupImpl::new(metadata, library.clone());
        let resolved = resolve_attrs(
            &lookup,
            &library,
            Some(reference),
            kind,
            &ResolveOptions {
                library_path_id: None,
                fetch_episodes: false,
                lookup_franchise: true,
            },
        )
        .await
        .map_err(|e| PluginError::invalid_request(format!("media-add: {e}")))?;
        let title = if resolved.metadata.title.trim().is_empty() {
            resolved.metadata.original_title.clone().unwrap_or_default()
        } else {
            resolved.metadata.title.clone()
        };
        let imdb_id = resolved
            .metadata
            .imdb_id
            .clone()
            .filter(|id| !id.is_empty());
        // `AddDefaults.resolve/3`'s franchise layer: the library most of a
        // movie's TMDB collection already lives in (`FranchiseLibrary`).
        let franchise_library_id = if kind == MediaKind::Movie {
            resolved.library_path_id.map(|id| id.to_string())
        } else {
            None
        };
        let defaults = library
            .resolve_add_defaults(
                Some(user.user_id),
                media_type,
                AddDefaultsOptions {
                    franchise_library_id,
                    ..AddDefaultsOptions::default()
                },
            )
            .await;
        Ok(PreparedAdd {
            media_type: media_type.to_owned(),
            title,
            original_title: resolved.metadata.original_title.clone(),
            year: resolved.metadata.year,
            poster_path: resolved.poster_path(),
            tmdb_id: resolved.tmdb_id,
            tvdb_id: resolved.tvdb_id,
            imdb_id,
            metadata_json: resolved.metadata_json().map(str::to_owned),
            metadata_source: resolved.metadata_source,
            defaults,
        })
    }

    async fn execute_media_add(
        &self,
        user: &Principal,
        prepared: &PreparedAdd,
    ) -> Result<MediaAddResult, PluginError> {
        let defaults = &prepared.defaults;
        let is_show = prepared.media_type == "tv_show";
        let input = AddMediaInput {
            media_type: prepared.media_type.clone(),
            title: prepared.title.clone(),
            original_title: prepared.original_title.clone(),
            year: prepared.year,
            tmdb_id: prepared.tmdb_id,
            tvdb_id: prepared.tvdb_id,
            imdb_id: prepared.imdb_id.clone(),
            metadata_json: prepared.metadata_json.clone(),
            metadata_source: is_show.then(|| prepared.metadata_source.clone()).flatten(),
            monitored: defaults.monitored,
            quality_profile_id: defaults.quality_profile_id,
            library_path_id: defaults
                .library_path_id
                .as_deref()
                .and_then(|id| Uuid::parse_str(id).ok()),
            monitor_new_seasons: is_show.then(|| defaults.monitor_new_seasons().to_owned()),
            episodes: Vec::new(),
            actor_type: "user".to_owned(),
            actor_id: user.user_id.to_string(),
        };
        match self.library().add_media(input).await {
            Ok(AddMediaOutcome::Created(media_item_id)) => {
                // `Media.Add.from_attrs/4`'s `queue_search`: a new movie gets
                // its search queued now; a new show's `EpisodeFetch` carries
                // `search_on_add` and queues the show search once episodes
                // exist.
                if is_show {
                    let jobs = self.jobs();
                    if let Err(error) = mydia_metadata::jobs::enqueue_episode_fetch(
                        &jobs,
                        media_item_id,
                        Some(defaults.season_monitoring.as_str()),
                        defaults.search_on_add,
                    )
                    .await
                    {
                        tracing::warn!(
                            media_item_id = %media_item_id,
                            %error,
                            "media-add failed to enqueue EpisodeFetch; fetching episodes inline"
                        );
                        if let Err(fetch_error) = mydia_metadata::jobs::fetch_episodes_inline(
                            &self.metadata(),
                            &self.library(),
                            media_item_id,
                            defaults.season_monitoring.as_str(),
                        )
                        .await
                        {
                            tracing::warn!(
                                media_item_id = %media_item_id,
                                error = %fetch_error,
                                "media-add inline episode fetch failed"
                            );
                        }
                        if defaults.search_on_add
                            && let Err(error) =
                                self.queue_movie_or_show_search(media_item_id, true).await
                        {
                            tracing::warn!(
                                media_item_id = %media_item_id,
                                %error,
                                "media-add failed to queue the search on add"
                            );
                        }
                    }
                } else if defaults.search_on_add
                    && let Err(error) = self.queue_movie_or_show_search(media_item_id, false).await
                {
                    tracing::warn!(
                        media_item_id = %media_item_id,
                        %error,
                        "media-add failed to queue the search on add"
                    );
                }
                Ok(MediaAddResult {
                    media_item_id,
                    already_in_library: false,
                })
            }
            Ok(AddMediaOutcome::AlreadyInLibrary(media_item_id)) => {
                let media_type = match prepared.media_type.as_str() {
                    "tv_show" => Some(RequestMediaType::TvShow),
                    "movie" => Some(RequestMediaType::Movie),
                    _ => None,
                };
                if let Some(media_type) = media_type {
                    // `MediaRequests.auto_approve_matching_requests(item, [])`.
                    self.requests()
                        .auto_approve_matching_requests(
                            media_type,
                            prepared.tmdb_id,
                            prepared.tvdb_id,
                            media_item_id,
                            Some(user.user_id),
                            None,
                            None,
                        )
                        .await
                        .map_err(requests_error)?;
                }
                Ok(MediaAddResult {
                    media_item_id,
                    already_in_library: true,
                })
            }
            Err(AddMediaError::Validation(errors)) => {
                let detail = errors
                    .iter()
                    .map(|e| format!("{} {}", e.field, e.message))
                    .collect::<Vec<_>>()
                    .join(", ");
                Err(PluginError::invalid_request(format!("media-add: {detail}")))
            }
            Err(AddMediaError::Library(error)) => Err(match error {
                mydia_library::LibraryError::NotFound => PluginError::not_found(error.to_string()),
                other => PluginError::internal(other.to_string()),
            }),
        }
    }

    async fn media_item_in_use(
        &self,
        user_id: Uuid,
        media_item_id: Uuid,
    ) -> Result<bool, PluginError> {
        self.library()
            .in_use(media_item_id, user_id)
            .await
            .map_err(|error| PluginError::internal(error.to_string()))
    }

    async fn delete_media_item(&self, media_item_id: Uuid) -> Result<(), PluginError> {
        self.library()
            .delete_media_item(media_item_id, false, "system", "media_context")
            .await
            .map(|_| ())
            .map_err(|error| match error {
                mydia_library::LibraryError::NotFound => PluginError::not_found(error.to_string()),
                other => PluginError::internal(other.to_string()),
            })
    }

    async fn resolve_metadata(
        &self,
        target: &MediaRef,
    ) -> Result<Option<MetadataSummary>, PluginError> {
        let media_type = match target.media_type.as_str() {
            "movie" => MediaKind::Movie,
            "tv_show" => MediaKind::TvShow,
            _ => return Ok(None),
        };
        let reference = if let Some(tmdb) = target.tmdb_id {
            Some(Ref::tmdb(i64::from(tmdb)))
        } else if media_type == MediaKind::TvShow {
            target.tvdb_id.map(|id| Ref::tvdb(i64::from(id)))
        } else {
            None
        };
        let Some(reference) = reference else {
            return Ok(None);
        };
        let opts = FetchOptions {
            media_type: Some(media_type),
            ..FetchOptions::default()
        };
        match self.metadata().fetch(reference, &opts).await {
            Ok(meta) => Ok(Some(MetadataSummary {
                title: meta
                    .title
                    .clone()
                    .or(meta.original_title.clone())
                    .unwrap_or_default(),
                year: meta.year,
                poster_path: meta.poster_path.clone(),
                media_type: target.media_type.clone(),
                content_rating: meta.content_rating.clone(),
                provider: reference.provider.as_str().to_owned(),
                provider_id: reference.id.to_string(),
                genres: meta.genres,
                origin_country: meta.origin_country,
                original_language: meta.original_language,
            })),
            Err(_) => Ok(None),
        }
    }

    async fn metadata_allowed(
        &self,
        user: &Principal,
        summary: &MetadataSummary,
    ) -> Result<bool, PluginError> {
        if user.is_admin() || user.restrictions.is_unrestricted() {
            return Ok(true);
        }
        let media_type = match summary.media_type.as_str() {
            "movie" => MediaKind::Movie,
            "tv_show" => MediaKind::TvShow,
            _ => return Ok(false),
        };
        let category = mydia_metadata::classify_category(
            media_type,
            &summary.genres,
            &summary.origin_country,
            summary.original_language.as_deref(),
        );
        let age = mydia_metadata::content_rating::min_age(summary.content_rating.as_deref());
        Ok(mydia_metadata::remote_filter::allowed(
            Some(category),
            age,
            &user.restrictions,
        ))
    }

    async fn owned_external_keys(&self) -> Result<HashSet<ProviderKey>, PluginError> {
        // The whole library, not the user's restricted view of it
        // (`Verifier.owned_keys/0`).
        let keys = self
            .library()
            .owned_provider_keys()
            .await
            .map_err(|error| PluginError::internal(format!("library lookup failed: {error}")))?;
        Ok(keys
            .into_iter()
            .map(|(media_type, provider, provider_id)| ProviderKey {
                media_type,
                provider: provider.to_owned(),
                provider_id,
            })
            .collect())
    }

    async fn outstanding_request_keys(&self) -> Result<HashSet<ProviderKey>, PluginError> {
        let mut out = HashSet::new();
        for status in [RequestStatus::Pending, RequestStatus::Approved] {
            let views = self
                .requests()
                .list_all(Some(status), None)
                .await
                .map_err(requests_error)?;
            for view in views {
                let media_type = match view.media_type {
                    RequestMediaType::Movie => "movie",
                    RequestMediaType::TvShow => "tv_show",
                };
                if let Some(id) = view.tmdb_id {
                    out.insert(ProviderKey {
                        media_type: media_type.to_owned(),
                        provider: "tmdb".to_owned(),
                        provider_id: id,
                    });
                }
                if let Some(id) = view.tvdb_id {
                    out.insert(ProviderKey {
                        media_type: media_type.to_owned(),
                        provider: "tvdb".to_owned(),
                        provider_id: id,
                    });
                }
            }
        }
        Ok(out)
    }

    async fn get_progress_in(
        &self,
        txn: &DatabaseTransaction,
        user_id: Uuid,
        content: ContentRef,
    ) -> Result<Option<ProgressSnapshot>, PluginError> {
        let row = self
            .playback()
            .get_in(txn, user_id, item_key(content))
            .await
            .map_err(|e| PluginError::internal(e.to_string()))?;
        Ok(row.map(|r| ProgressSnapshot {
            watched: r.watched == Some(true),
            position_seconds: Some(r.position_seconds),
            duration_seconds: Some(r.duration_seconds),
        }))
    }

    async fn save_progress_in(
        &self,
        txn: &DatabaseTransaction,
        user_id: Uuid,
        content: ContentRef,
        write: &ProgressWrite,
        origin: &str,
    ) -> Result<(), PluginError> {
        let playback = self.playback();
        let key = item_key(content);
        if let Some(position) = write.position_seconds {
            let duration = write.duration_seconds.unwrap_or(1).max(1);
            if write.authoritative_watched {
                playback
                    .save_authoritative_in(
                        txn,
                        user_id,
                        key,
                        position,
                        duration,
                        write.watched,
                        write.watched_at,
                        origin,
                    )
                    .await
                    .map_err(|e| PluginError::invalid_request(e.to_string()))?;
            } else {
                playback
                    .update_in(
                        txn,
                        user_id,
                        key,
                        Attr::Int(i64::from(position)),
                        Attr::Int(i64::from(duration)),
                        origin,
                    )
                    .await
                    .map_err(|e| PluginError::invalid_request(e.to_string()))?;
                if write.watched {
                    playback
                        .mark_watched_in(txn, user_id, key, origin)
                        .await
                        .map_err(|e| PluginError::internal(e.to_string()))?;
                }
            }
            Ok(())
        } else if write.watched {
            match self
                .ensure_watched_in(txn, user_id, content, write.watched_at, origin)
                .await?
            {
                WatchWriteStatus::NotFound => Err(PluginError::not_found("no progress row")),
                _ => Ok(()),
            }
        } else {
            match playback.mark_unwatched_in(txn, user_id, key, origin).await {
                Ok(()) => Ok(()),
                Err(mydia_streaming::playback::PlaybackError::NotFound) => {
                    Err(PluginError::not_found("no progress row"))
                }
                Err(e) => Err(PluginError::internal(e.to_string())),
            }
        }
    }

    async fn ensure_watched_in(
        &self,
        txn: &DatabaseTransaction,
        user_id: Uuid,
        content: ContentRef,
        watched_at: Option<DateTime<Utc>>,
        origin: &str,
    ) -> Result<WatchWriteStatus, PluginError> {
        let playback = self.playback();
        let key = item_key(content);
        if let Some(row) = playback
            .get_in(txn, user_id, key)
            .await
            .map_err(|e| PluginError::internal(e.to_string()))?
            && row.watched == Some(true)
        {
            return Ok(WatchWriteStatus::AlreadyWatched);
        }
        playback
            .ensure_watched_at_in(txn, user_id, key, watched_at, origin)
            .await
            .map_err(|e| PluginError::internal(e.to_string()))?;
        Ok(WatchWriteStatus::Changed)
    }

    async fn delete_progress_in(
        &self,
        txn: &DatabaseTransaction,
        user_id: Uuid,
        content: ContentRef,
        origin: &str,
    ) -> Result<(), PluginError> {
        match self
            .playback()
            .mark_unwatched_in(txn, user_id, item_key(content), origin)
            .await
        {
            Ok(()) => Ok(()),
            Err(e) => {
                let msg = e.to_string();
                if msg.to_ascii_lowercase().contains("not found") {
                    Err(PluginError::not_found("no progress row"))
                } else {
                    Err(PluginError::internal(msg))
                }
            }
        }
    }

    async fn visible_item_ids_in(
        &self,
        txn: &DatabaseTransaction,
        user: &Principal,
        ids: &[Uuid],
    ) -> Result<Vec<Uuid>, PluginError> {
        self.library()
            .visible_item_ids_in(txn, user, ids)
            .await
            .map_err(db_error)
    }

    async fn add_favorite_in(
        &self,
        txn: &DatabaseTransaction,
        user: &Principal,
        media_item_id: Uuid,
    ) -> Result<FavoriteResult, PluginError> {
        let collections = self.collections();
        if self
            .library()
            .visible_item_ids_in(txn, user, &[media_item_id])
            .await
            .map_err(db_error)?
            .is_empty()
        {
            return Ok(FavoriteResult::NotFound);
        }
        if collections
            .favorited_in(txn, user, &[media_item_id])
            .await
            .map_err(collections_error)?
            .contains(&media_item_id)
        {
            return Ok(FavoriteResult::AlreadyFavorited);
        }
        let now_fav = collections
            .toggle_favorite_in(txn, user, media_item_id)
            .await
            .map_err(collections_error)?;
        Ok(if now_fav {
            FavoriteResult::Changed
        } else {
            FavoriteResult::AlreadyFavorited
        })
    }

    async fn create_collection_in(
        &self,
        txn: &DatabaseTransaction,
        user: &Principal,
        input: &CollectionInput,
    ) -> Result<Uuid, PluginError> {
        let attrs = collection_attrs(input, true);
        self.collections()
            .create_in(txn, user, attrs)
            .await
            .map_err(collections_error)
    }

    async fn update_collection_in(
        &self,
        txn: &DatabaseTransaction,
        user: &Principal,
        id: Uuid,
        input: &CollectionInput,
    ) -> Result<(), PluginError> {
        let attrs = collection_attrs(input, false);
        self.collections()
            .update_in(txn, user, id, attrs)
            .await
            .map_err(collections_error)
    }

    async fn collection_state_in(
        &self,
        txn: &DatabaseTransaction,
        user: &Principal,
        id: Uuid,
    ) -> Result<Option<CollectionSnapshot>, PluginError> {
        let record = self
            .collections()
            .record_in(txn, user, id)
            .await
            .map_err(collections_error)?;
        Ok(record.map(|v| CollectionSnapshot {
            id: v.id,
            name: v.name,
            description: v.description,
            kind: v.kind,
            smart_rules: v.smart_rules,
            is_system: v.is_system,
            owner: v.owner,
        }))
    }

    async fn collection_item_ids_in(
        &self,
        txn: &DatabaseTransaction,
        user: &Principal,
        id: Uuid,
    ) -> Result<Vec<Uuid>, PluginError> {
        self.collections()
            .item_ids_in(txn, user, id)
            .await
            .map_err(collections_error)
    }

    async fn add_collection_items_in(
        &self,
        txn: &DatabaseTransaction,
        user: &Principal,
        id: Uuid,
        media_item_ids: &[Uuid],
    ) -> Result<usize, PluginError> {
        let added = self
            .collections()
            .add_items_in(txn, user, id, media_item_ids)
            .await
            .map_err(collections_error)?;
        Ok(usize::try_from(added).unwrap_or(usize::MAX))
    }

    async fn remove_collection_item_in(
        &self,
        txn: &DatabaseTransaction,
        user: &Principal,
        id: Uuid,
        media_item_id: Uuid,
    ) -> Result<(), PluginError> {
        self.collections()
            .remove_item_in(txn, user, id, media_item_id)
            .await
            .map_err(collections_error)
    }

    async fn create_request_in(
        &self,
        txn: &DatabaseTransaction,
        user: &Principal,
        input: &RequestInput,
    ) -> Result<RequestCreateResult, PluginError> {
        let media_type = match input.media_type.as_str() {
            "movie" => RequestMediaType::Movie,
            "tv_show" => RequestMediaType::TvShow,
            other => {
                return Err(PluginError::invalid_request(format!(
                    "unknown media type {other}"
                )));
            }
        };
        let req = CreateRequestInput {
            media_type,
            title: input.title.clone(),
            original_title: None,
            year: input.year,
            tmdb_id: input.tmdb_id,
            tvdb_id: input.tvdb_id,
            imdb_id: None,
            poster_path: None,
            requester_notes: None,
        };
        match self.requests().create_request_in(txn, user, req).await {
            Ok(view) => Ok(RequestCreateResult::Created(view.id)),
            Err(e) => {
                let msg = e.to_string();
                if msg.contains("already requested") || msg.contains("duplicate") {
                    Ok(RequestCreateResult::AlreadyRequested)
                } else if msg.contains("already") {
                    Ok(RequestCreateResult::AlreadyInLibrary)
                } else {
                    Err(requests_error(e))
                }
            }
        }
    }

    async fn execute_media_add_in(
        &self,
        txn: &DatabaseTransaction,
        user: &Principal,
        prepared: &PreparedAdd,
    ) -> Result<MediaAddResult, PluginError> {
        let defaults = &prepared.defaults;
        let is_show = prepared.media_type == "tv_show";
        let input = AddMediaInput {
            media_type: prepared.media_type.clone(),
            title: prepared.title.clone(),
            original_title: prepared.original_title.clone(),
            year: prepared.year,
            tmdb_id: prepared.tmdb_id,
            tvdb_id: prepared.tvdb_id,
            imdb_id: prepared.imdb_id.clone(),
            metadata_json: prepared.metadata_json.clone(),
            metadata_source: is_show.then(|| prepared.metadata_source.clone()).flatten(),
            monitored: defaults.monitored,
            quality_profile_id: defaults.quality_profile_id,
            library_path_id: defaults
                .library_path_id
                .as_deref()
                .and_then(|id| Uuid::parse_str(id).ok()),
            monitor_new_seasons: is_show.then(|| defaults.monitor_new_seasons().to_owned()),
            episodes: Vec::new(),
            actor_type: "user".to_owned(),
            actor_id: user.user_id.to_string(),
        };
        match self.library().add_media_in(txn, input).await {
            Ok(AddMediaOutcome::Created(media_item_id)) => {
                if is_show {
                    let jobs = self.jobs();
                    if let Err(error) = mydia_metadata::jobs::enqueue_episode_fetch_in(
                        txn,
                        &jobs,
                        media_item_id,
                        Some(defaults.season_monitoring.as_str()),
                        defaults.search_on_add,
                    )
                    .await
                    {
                        tracing::warn!(
                            media_item_id = %media_item_id,
                            %error,
                            "media-add failed to enqueue EpisodeFetch; fetching episodes inline"
                        );
                        if let Err(fetch_error) = mydia_metadata::jobs::fetch_episodes_inline(
                            &self.metadata(),
                            &self.library(),
                            media_item_id,
                            defaults.season_monitoring.as_str(),
                        )
                        .await
                        {
                            tracing::warn!(
                                media_item_id = %media_item_id,
                                error = %fetch_error,
                                "media-add inline episode fetch failed"
                            );
                        }
                        if defaults.search_on_add
                            && let Err(error) = self
                                .queue_movie_or_show_search_in(txn, media_item_id, true)
                                .await
                        {
                            tracing::warn!(
                                media_item_id = %media_item_id,
                                %error,
                                "media-add failed to queue the search on add"
                            );
                        }
                    }
                } else if defaults.search_on_add
                    && let Err(error) = self
                        .queue_movie_or_show_search_in(txn, media_item_id, false)
                        .await
                {
                    tracing::warn!(
                        media_item_id = %media_item_id,
                        %error,
                        "media-add failed to queue the search on add"
                    );
                }
                Ok(MediaAddResult {
                    media_item_id,
                    already_in_library: false,
                })
            }
            Ok(AddMediaOutcome::AlreadyInLibrary(media_item_id)) => {
                let media_type = match prepared.media_type.as_str() {
                    "tv_show" => Some(RequestMediaType::TvShow),
                    "movie" => Some(RequestMediaType::Movie),
                    _ => None,
                };
                if let Some(media_type) = media_type {
                    self.requests()
                        .auto_approve_matching_requests_in(
                            txn,
                            media_type,
                            prepared.tmdb_id,
                            prepared.tvdb_id,
                            media_item_id,
                            Some(user.user_id),
                            None,
                            None,
                        )
                        .await
                        .map_err(requests_error)?;
                }
                Ok(MediaAddResult {
                    media_item_id,
                    already_in_library: true,
                })
            }
            Err(AddMediaError::Validation(errors)) => {
                let detail = errors
                    .iter()
                    .map(|e| format!("{} {}", e.field, e.message))
                    .collect::<Vec<_>>()
                    .join(", ");
                Err(PluginError::invalid_request(format!("media-add: {detail}")))
            }
            Err(AddMediaError::Library(error)) => Err(match error {
                mydia_library::LibraryError::NotFound => PluginError::not_found(error.to_string()),
                other => PluginError::internal(other.to_string()),
            }),
        }
    }
}

impl DefaultHooks {
    async fn queue_movie_or_show_search_in(
        &self,
        txn: &DatabaseTransaction,
        media_item_id: Uuid,
        is_show: bool,
    ) -> Result<mydia_jobs::Inserted, mydia_jobs::JobsError> {
        let id = media_item_id.to_string();
        let job = if is_show {
            mydia_indexers::jobs::TV_SHOW_SEARCH.new_job(serde_json::json!({
                "mode": "show",
                "media_item_id": id,
                "bypass_delay": true,
            }))
        } else {
            mydia_indexers::jobs::MOVIE_SEARCH.new_job(serde_json::json!({
                "mode": "specific",
                "media_item_id": id,
                "bypass_delay": true,
            }))
        };
        self.jobs().insert_in(txn, job).await
    }
}

fn library_hit(r: LibraryHit) -> SearchHit {
    let item_type = match r.kind {
        SearchKind::Movie => "movie",
        SearchKind::TvShow => "tv_show",
        SearchKind::Episode => "episode",
        SearchKind::Collection => "collection",
    };
    SearchHit {
        kind: "library".to_owned(),
        item_type: item_type.to_owned(),
        title: r.title,
        year: r.year,
        media_item_id: Some(r.id),
        tmdb_id: None,
        tvdb_id: None,
        poster_path: r.poster_path,
        overview: None,
        vote_count: None,
    }
}

fn request_row(v: MediaRequestView) -> RequestRow {
    RequestRow {
        id: v.id,
        title: v.title,
        media_type: match v.media_type {
            RequestMediaType::Movie => "movie",
            RequestMediaType::TvShow => "tv_show",
        }
        .to_owned(),
        status: v.status.as_str().to_owned(),
        year: v.year,
        tmdb_id: v.tmdb_id,
        updated_at: v.updated_at,
    }
}

fn collection_attrs(input: &CollectionInput, _create: bool) -> CollectionAttrs {
    CollectionAttrs {
        name: input.name.clone(),
        description: input.description.clone(),
        kind: input.kind.clone(),
        visibility: None,
        sort_order: None,
        smart_rules: input.smart_rules.clone(),
        sidebar_icon: None,
        pinned_position: None,
        exclusive: None,
        position: None,
    }
}

/// Re-exported for tests that need to build keys.
pub fn provider_key(media_type: &str, provider: &str, provider_id: i32) -> ProviderKey {
    ProviderKey {
        media_type: media_type.to_owned(),
        provider: provider.to_owned(),
        provider_id,
    }
}

/// Keep the `CollectionAttrs` import used in all cfgs.
pub fn blank_collection_attrs() -> CollectionAttrs {
    collection_attrs(&CollectionInput::default(), true)
}

/// Small helper for the `HashMap` type used by the host functions.
pub type ProgressMap = HashMap<Uuid, ProgressSnapshot>;

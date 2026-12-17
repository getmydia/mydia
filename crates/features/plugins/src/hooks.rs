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
use mydia_events::EventBus;
use mydia_library::Library;
use mydia_library::api_items::ExternalId;
use mydia_library::detail::MediaDetail;
use mydia_library::hooks::ItemKey;
use mydia_library::search::{SearchKind, SearchResult as LibraryHit};
use mydia_metadata::{FetchOptions, MediaKind, Metadata, Provider, Ref, SearchOptions};
use mydia_requests::{
    CreateRequestInput, MediaRequestView, RequestMediaType, RequestStatus, RequestsService,
};
use mydia_streaming::playback::{Attr, Playback};
use serde::{Deserialize, Serialize};
use serde_json::Value;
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
    pub year: Option<i32>,
    pub poster_path: Option<String>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MediaAddResult {
    pub media_item_id: Uuid,
    pub already_in_library: bool,
}

fn unsupported(what: &str) -> PluginError {
    // SIMPLIFIED(plugins): trait-default hook seams that use this helper
    // (data-list pagination for media_item/library_item/playback_progress,
    // watch_history, media:add prepare/execute, and the write seams a test
    // double does not override) return unsupported until the owning slice
    // exposes a public service API; DefaultHooks implements the available
    // public APIs directly.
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
        // SIMPLIFIED(plugins): DefaultHooks does not override this, so a shelf
        // fill does not exclude titles already owned in the library (Elixir
        // does); the full port wires the library's external-id ownership query.
        Ok(HashSet::new())
    }

    async fn outstanding_request_keys(&self) -> Result<HashSet<ProviderKey>, PluginError> {
        Ok(HashSet::new())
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
        Library::new(self.db.clone(), self.clock.clone(), self.events.clone())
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

    async fn accounts(&self) -> Accounts {
        Accounts::new(self.db.clone(), self.clock.clone(), self.events.clone())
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
        _user: &Principal,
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
        let mut hits = Vec::new();
        let mut any_ok = false;
        for kind in &kinds {
            let media_type = match *kind {
                "movie" => MediaKind::Movie,
                "tv_show" => MediaKind::TvShow,
                _ => continue,
            };
            let opts = SearchOptions {
                media_type: Some(media_type),
                ..SearchOptions::default()
            };
            match metadata.search(query, &opts).await {
                Ok(results) => {
                    any_ok = true;
                    for r in results {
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
                }
                Err(_) => {}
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
        let views = self
            .requests()
            .list_for_user(user, None)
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
            .list_downloads()
            .await
            .map_err(|e| PluginError::internal(e.to_string()))?;
        let library = self.library();
        let mut out = Vec::new();
        for row in rows {
            let mut matches = row
                .media_item_id
                .is_some_and(|id| requested.contains(&id.0));
            if !matches
                && let Some(episode_id) = row.episode_id
                && let Ok(Some(show_id)) = library.episode_show(episode_id.0).await
            {
                matches = requested.contains(&show_id);
            }
            if !matches {
                continue;
            }
            let metadata = row
                .metadata
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok());
            let progress = metadata
                .as_ref()
                .and_then(|m| m.get("progress"))
                .and_then(Value::as_f64);
            let eta = metadata
                .as_ref()
                .and_then(|m| m.get("eta"))
                .and_then(Value::as_i64);
            let status = if row.imported_at.is_some() {
                "imported"
            } else if row.completed_at.is_some() {
                "completed"
            } else if row.error_message.is_some() {
                "failed"
            } else {
                "downloading"
            };
            out.push(DownloadRow {
                id: row.id.0,
                title: row.title,
                status: status.to_owned(),
                progress,
                eta_seconds: eta,
            });
        }
        Ok(out)
    }

    async fn list_user_collections(
        &self,
        user: &Principal,
    ) -> Result<Vec<CollectionRow>, PluginError> {
        let views = self
            .collections()
            .list(user)
            .await
            .map_err(collections_error)?;
        Ok(views
            .into_iter()
            .filter(|v| v.owner == user.user_id)
            .map(|v| CollectionRow {
                id: v.id,
                name: v.name,
                kind: v.kind,
                item_count: v.item_count,
                is_system: v.is_system,
                // SIMPLIFIED(plugins): CollectionView exposes no updated_at;
                // the page row reports none rather than a fabricated time.
                updated_at: None,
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
            } else if let Ok(Some(_)) = playback.get(user_id, key).await {
                // keep unwatched state; `update` never flips an unwatched row true.
            }
            Ok(())
        } else if write.watched {
            match self.ensure_watched(user_id, content, origin).await? {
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
        playback
            .mark_watched(user_id, key, origin)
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
            })),
            Err(_) => Ok(None),
        }
    }

    async fn metadata_allowed(
        &self,
        user: &Principal,
        _summary: &MetadataSummary,
    ) -> Result<bool, PluginError> {
        // SIMPLIFIED(plugins): category classification and content-rating age
        // parsing for catalog results are not wired; a restricted user gets
        // fail-closed filtering until the library's classifier is exposed.
        if user.is_admin() || user.restrictions.is_unrestricted() {
            return Ok(true);
        }
        let _ = self.accounts().await;
        Ok(false)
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

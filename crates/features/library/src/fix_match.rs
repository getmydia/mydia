//! Fix Match (`Mydia.Media.FixMatch`): re-points a wrongly matched movie or
//! show at the title it really is.
//!
//! An item accepted under the wrong title keeps its settings (monitoring,
//! quality profile, collections) and only its identity changes. The search
//! runs against the item's own provider with the operator's query, because the
//! item's stored title is the wrong one and searching by it is how the bad
//! match was made. Changing provider is the modal's toggle job: a show fixed
//! onto a provider its library does not use is pinned there, so the next
//! refresh does not re-identify it away from the fix.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use mydia_core::auth::Principal;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::DbError;
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, IntoActiveModel as _,
    PaginatorTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _, Set,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::add::{IdentityWrite, upsert_episodes_txn, write_identity_txn};
use crate::edits::NewSeasons;
use crate::entities::{episodes, import_candidates, media_files, media_items};
use crate::hooks::{ProviderEpisode, ProviderSearchResult};
use crate::maintenance::reclassify::classify;
use crate::match_media::min_age;
use crate::new_episodes::{Aired, PREMIERE};
use crate::{Library, scope};

const TMDB: &str = "tmdb";
const TVDB: &str = "tvdb";
const MOVIE: &str = "movie";
const TV_SHOW: &str = "tv_show";

/// A metadata provider a fix-match searches and adopts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum FixProvider {
    Tmdb,
    Tvdb,
}

impl FixProvider {
    fn parse(value: &str) -> Option<Self> {
        match value {
            TMDB => Some(Self::Tmdb),
            TVDB => Some(Self::Tvdb),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Tmdb => TMDB,
            Self::Tvdb => TVDB,
        }
    }
}

/// What refreshing an item's metadata should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshDecision {
    /// Read the item's own provider again. `ambiguous`: its files span
    /// libraries with different providers.
    Refetch { ambiguous: bool },
    /// Its library uses another provider, on which it has to be found first.
    Reidentify { provider: &'static str },
}

/// The library provider a show lives under (`ProviderSwitch.resolve_library_provider/1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LibraryProvider {
    Ok(FixProvider),
    Ambiguous,
    None,
}

/// The Fix Match modal's starting state for an item: the provider it
/// searches (`FixMatch.provider_for/1`) and the item's id there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FixMatchState {
    /// `tmdb` or `tvdb`.
    pub provider: String,
    pub current_provider_id: Option<String>,
}

/// One search hit as the picker shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FixMatchResult {
    pub provider_id: String,
    pub provider: String,
    pub media_type: String,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub poster_path: Option<String>,
}

/// Search parameters (`FixMatch.search/6`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FixMatchSearchInput {
    pub query: String,
    /// A parsed year (`parse_year/1` rejects values outside 1800..3000).
    pub year: Option<i32>,
    /// A show's provider toggle; a movie is always TMDB.
    pub provider: Option<String>,
}

/// The search outcome: the provider searched and its visible hits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FixMatchSearchOutcome {
    pub provider: String,
    pub results: Vec<FixMatchResult>,
}

/// Adopt parameters (`FixMatch.adopt/5`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FixMatchAdoptInput {
    pub provider_id: String,
    /// A show's provider override; a movie is always TMDB.
    pub provider: Option<String>,
    /// The picked result's provider, checked against the target
    /// (`candidate_from?/2`): an id only identifies a title on the provider
    /// that issued it.
    pub candidate_provider: Option<String>,
}

/// Outcome of adopting a candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FixMatchAdoptOutcome {
    pub id: String,
    pub title: String,
    pub message: String,
}

/// Why Fix Match refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum FixMatchError {
    #[error("You do not have permission to modify media items")]
    NotAllowed,
    #[error("Media item not found")]
    NotFound,
    #[error("invalid provider_type, must be 'tmdb' or 'tvdb'")]
    InvalidProviderType,
    #[error("provider_id is required")]
    ProviderIdRequired,
    #[error("provider_id must be numeric")]
    InvalidProviderId,
    #[error("This title is outside what your account is allowed to access.")]
    Restricted,
    #[error("Search failed: {0}")]
    SearchFailed(String),
    #[error("Could not change the match: {0}")]
    FetchFailed(String),
    #[error(
        "Could not change the match: provider mismatch (candidate is {candidate}, expected {target})"
    )]
    ProviderMismatch { candidate: String, target: String },
    #[error("{}", already_in_library_message(title, media_type))]
    AlreadyInLibrary {
        id: Uuid,
        title: String,
        media_type: String,
    },
    #[error("Could not change the match: season {season} fetch failed: {reason}")]
    SeasonFetchFailed { season: i32, reason: String },
    #[error("Could not change the match: missing tvdb_season_id for season {season}")]
    MissingTvdbSeasonId { season: i32 },
    #[error("Could not change the match: no episodes")]
    NoEpisodes,
    #[error(
        "Could not change the match: incomplete episode recreation (expected {expected}, created {actual})"
    )]
    IncompleteEpisodeRecreation { expected: usize, actual: usize },
    #[error("Could not change the match: {0}")]
    ProviderSwitchFailed(String),
    #[error("Failed to update media item: {0}")]
    UpdateFailed(String),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sea_orm::DbErr> for FixMatchError {
    fn from(error: sea_orm::DbErr) -> Self {
        Self::Db(DbError::Query(error))
    }
}

fn already_in_library_message(title: &str, media_type: &str) -> String {
    let noun = if media_type == MOVIE { "movie" } else { "show" };
    format!(
        "{title} is already in your library. Use \"Not this {noun}\" on the files to move them there."
    )
}

impl Classify for FixMatchError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::NotAllowed | Self::Restricted => ErrorKind::Forbidden,
            Self::NotFound => ErrorKind::NotFound,
            Self::AlreadyInLibrary { .. } => ErrorKind::Conflict,
            Self::InvalidProviderType
            | Self::ProviderIdRequired
            | Self::InvalidProviderId
            | Self::SearchFailed(_)
            | Self::FetchFailed(_)
            | Self::ProviderMismatch { .. }
            | Self::SeasonFetchFailed { .. }
            | Self::MissingTvdbSeasonId { .. }
            | Self::NoEpisodes
            | Self::IncompleteEpisodeRecreation { .. }
            | Self::ProviderSwitchFailed(_)
            | Self::UpdateFailed(_) => ErrorKind::Invalid,
            Self::Db(_) => ErrorKind::Internal,
        }
    }
}

fn parse_provider_id(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    if trimmed.is_empty() || !trimmed.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    trimmed.parse::<i64>().ok().filter(|id| *id > 0)
}

fn metadata_value(json: Option<&str>) -> Value {
    json.and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or(Value::Null)
}

fn normalize_id(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(number) => number.as_i64().filter(|id| *id > 0),
        Value::String(text) => text
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0)
            .filter(|_| !text.starts_with('+')),
        _ => None,
    }
}

/// `Refresh.extract_year/1`: the release or first-air date's year, else the
/// fetched year (the provider struct's own).
fn extract_year(meta: &Value, fallback: Option<i32>) -> Option<i32> {
    for key in ["release_date", "first_air_date"] {
        if let Some(year) = meta
            .get(key)
            .and_then(Value::as_str)
            .and_then(|date| date.get(..4))
            .and_then(|year| year.parse::<i32>().ok())
        {
            return Some(year);
        }
    }
    meta.get("year")
        .and_then(Value::as_i64)
        .and_then(|year| i32::try_from(year).ok())
        .or(fallback)
}

/// `MediaItem.put_content_rating_age/1`: the age column derived from the
/// metadata's content rating, for every write that sets the metadata.
pub(crate) fn content_rating_age(metadata_json: Option<&str>) -> Option<i32> {
    let meta = metadata_value(metadata_json);
    min_age(meta.get("content_rating").and_then(Value::as_str))
}

/// `ItemWrites.writable?/2`: whether `p`'s content restrictions let them
/// write an item with the classified category and rating `metadata_json`
/// carries.
fn writable_within_restrictions(
    p: &Principal,
    media_type: &str,
    metadata_json: Option<&str>,
) -> bool {
    if p.restrictions.is_unrestricted() {
        return true;
    }
    let category = classify(media_type, metadata_json);
    let age = content_rating_age(metadata_json);
    let category_ok = p
        .restrictions
        .allowed_categories
        .as_ref()
        .is_none_or(|allowed| allowed.is_empty() || allowed.iter().any(|a| a == category));
    let age_ok = p
        .restrictions
        .max_content_age
        .is_none_or(|max| age.is_some_and(|age| age <= max));
    category_ok && age_ok
}

#[derive(Debug, Clone)]
struct SeasonRef {
    season_number: i32,
    tvdb_season_id: Option<i64>,
}

fn seasons_from_meta(meta: &Value) -> Vec<SeasonRef> {
    meta.get("seasons")
        .and_then(Value::as_array)
        .map(|seasons| {
            seasons
                .iter()
                .filter_map(|season| {
                    let season_number = season
                        .get("season_number")
                        .and_then(Value::as_i64)
                        .and_then(|n| i32::try_from(n).ok())?;
                    let tvdb_season_id = season.get("tvdb_season_id").and_then(Value::as_i64);
                    Some(SeasonRef {
                        season_number,
                        tvdb_season_id,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `ImportCandidates.Store.provider_identity/1`'s clauses in Elixir's order.
pub(crate) fn provider_identity(item: &media_items::Model) -> (Option<String>, Option<String>) {
    match item.metadata_source.as_deref() {
        Some(TMDB) => (Some(TMDB.to_owned()), item.tmdb_id.map(|id| id.to_string())),
        Some(TVDB) => (Some(TVDB.to_owned()), item.tvdb_id.map(|id| id.to_string())),
        _ => {
            if let Some(tvdb) = item.tvdb_id {
                (Some(TVDB.to_owned()), Some(tvdb.to_string()))
            } else if let Some(tmdb) = item.tmdb_id {
                (Some(TMDB.to_owned()), Some(tmdb.to_string()))
            } else {
                (None, None)
            }
        }
    }
}

fn abort_db(abort: &Arc<Mutex<Option<FixMatchError>>>, error: FixMatchError) -> DbError {
    if let Ok(mut slot) = abort.lock() {
        *slot = Some(error);
    }
    DbError::UnknownState("fix match rolled back".to_owned())
}

pub(crate) struct StageCandidate {
    pub(crate) lp_id: DbUuid,
    pub(crate) rel: String,
    pub(crate) anchor_key: String,
    pub(crate) size: Option<i64>,
    pub(crate) discovered_at: UtcSeconds,
    pub(crate) provider_type: Option<String>,
    pub(crate) provider_id: Option<String>,
    pub(crate) title: String,
    pub(crate) year: Option<i32>,
    pub(crate) media_type: String,
    pub(crate) parsed_info: String,
    pub(crate) now: UtcSeconds,
}

/// `ImportCandidates.stage_item_file/3` inside `txn`: upsert the candidate at
/// `(library_path_id, relative_path)` under the item's provider identity,
/// title and year.
pub(crate) async fn upsert_candidate_txn(
    txn: &sea_orm::DatabaseTransaction,
    c: &StageCandidate,
) -> Result<(), DbError> {
    let existing = import_candidates::Entity::find()
        .filter(import_candidates::Column::LibraryPathId.eq(c.lp_id))
        .filter(import_candidates::Column::RelativePath.eq(&c.rel))
        .one(txn)
        .await?;
    if let Some(row) = existing {
        let mut active = row.into_active_model();
        active.anchor_key = Set(c.anchor_key.clone());
        active.size = Set(c.size);
        active.discovered_at = Set(c.discovered_at);
        active.provider_type = Set(c.provider_type.clone());
        active.provider_id = Set(c.provider_id.clone());
        active.title = Set(Some(c.title.clone()));
        active.year = Set(c.year);
        active.media_type = Set(Some(c.media_type.clone()));
        active.parsed_info = Set(Some(c.parsed_info.clone()));
        active.updated_at = Set(c.now);
        active.update(txn).await?;
    } else {
        import_candidates::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            library_path_id: Set(c.lp_id),
            relative_path: Set(c.rel.clone()),
            anchor_key: Set(c.anchor_key.clone()),
            size: Set(c.size),
            mtime: Set(None),
            parsed_info: Set(Some(c.parsed_info.clone())),
            provider_type: Set(c.provider_type.clone()),
            provider_id: Set(c.provider_id.clone()),
            title: Set(Some(c.title.clone())),
            year: Set(c.year),
            media_type: Set(Some(c.media_type.clone())),
            confidence: Set(None),
            attempts: Set(0),
            last_error: Set(None),
            next_retry_at: Set(None),
            dismissed_at: Set(None),
            discovered_at: Set(c.discovered_at),
            inserted_at: Set(c.now),
            updated_at: Set(c.now),
            queued_op: Set(None),
            queued_at: Set(None),
            queue_error: Set(None),
            returned_at: Set(None),
        }
        .insert(txn)
        .await?;
    }
    Ok(())
}

/// `ImportCandidates.demote_episode_files/1`: stages each of the episode's
/// files as an import candidate under the show's identity and deletes its
/// `media_files` row, keeping the bytes on disk.
async fn demote_episode_files(
    lib: &Library,
    txn: &sea_orm::DatabaseTransaction,
    item: &media_items::Model,
    episode: &episodes::Model,
    now: UtcSeconds,
    abort: &Arc<Mutex<Option<FixMatchError>>>,
) -> Result<(), DbError> {
    let files = media_files::Entity::find()
        .filter(media_files::Column::EpisodeId.eq(episode.id))
        .order_by_asc(media_files::Column::Id)
        .all(txn)
        .await?;
    let (provider_type, provider_id) = provider_identity(item);
    let parsed_info = json!({
        "season": episode.season_number,
        "episodes": [episode.episode_number],
        "type": item.r#type,
    })
    .to_string();
    for file in files {
        let Some(lp_id) = file.library_path_id else {
            return Err(abort_db(
                abort,
                FixMatchError::ProviderSwitchFailed("episode file has no library path".to_owned()),
            ));
        };
        let Some(rel) = file.relative_path.as_deref() else {
            return Err(abort_db(
                abort,
                FixMatchError::ProviderSwitchFailed("episode file has no relative path".to_owned()),
            ));
        };
        let root = match &lib.paths {
            Some(paths) => match paths.get(&lp_id.0.to_string()).await {
                Ok(Some(path)) => path.path,
                Ok(None) => {
                    return Err(abort_db(
                        abort,
                        FixMatchError::ProviderSwitchFailed(format!(
                            "library path {} not found",
                            lp_id.0
                        )),
                    ));
                }
                Err(error) => {
                    return Err(abort_db(abort, FixMatchError::ProviderSwitchFailed(error)));
                }
            },
            None => {
                return Err(abort_db(
                    abort,
                    FixMatchError::ProviderSwitchFailed("library paths unavailable".to_owned()),
                ));
            }
        };
        let full = crate::maintenance::dirs::join_storage(&root, rel);
        let anchor = crate::scan::anchor::anchor_for(&full, &root);
        let stage = StageCandidate {
            lp_id,
            rel: rel.to_owned(),
            anchor_key: anchor.cluster_key,
            size: file.size,
            discovered_at: file.inserted_at,
            provider_type: provider_type.clone(),
            provider_id: provider_id.clone(),
            title: item.title.clone(),
            year: item.year,
            media_type: item.r#type.clone(),
            parsed_info: parsed_info.clone(),
            now,
        };
        upsert_candidate_txn(txn, &stage).await?;
        media_files::Entity::delete_by_id(file.id).exec(txn).await?;
    }
    Ok(())
}

struct ProviderSwitchRequest {
    item_id: Uuid,
    write: IdentityWrite,
    season_episodes: Vec<(i32, Vec<ProviderEpisode>)>,
    expected_episodes: usize,
}

impl Library {
    /// `FixMatch.provider_for/1`: movies use TMDB; a pinned show uses its
    /// stored source; otherwise a show uses its library's provider when the
    /// libraries agree, falling back to its stored source.
    async fn fix_match_provider_for(
        &self,
        item: &media_items::Model,
    ) -> Result<FixProvider, FixMatchError> {
        if item.r#type != TV_SHOW {
            return Ok(FixProvider::Tmdb);
        }
        if item.metadata_source_pinned {
            return Ok(Self::stored_provider(item));
        }
        match self.resolve_library_provider(item).await? {
            LibraryProvider::Ok(provider) => Ok(provider),
            LibraryProvider::Ambiguous | LibraryProvider::None => Ok(Self::stored_provider(item)),
        }
    }

    /// `FixMatch.current_provider_id/1`: the item's id on `provider`, as the
    /// string a search result carries.
    fn current_provider_id(item: &media_items::Model, provider: FixProvider) -> Option<String> {
        match provider {
            FixProvider::Tmdb => item.tmdb_id.map(|id| id.to_string()),
            FixProvider::Tvdb => item.tvdb_id.map(|id| id.to_string()),
        }
    }

    /// `Refresh.resolve_provider/1`'s source: `metadata_source` wins when it
    /// has that provider's id, then the legacy TVDB-precedence id rule, then
    /// the stored metadata blob's own provenance; TMDB when unknown.
    fn stored_provider(item: &media_items::Model) -> FixProvider {
        let source = item.metadata_source.as_deref().and_then(FixProvider::parse);
        if source == Some(FixProvider::Tmdb) && item.tmdb_id.is_some() {
            return FixProvider::Tmdb;
        }
        if source == Some(FixProvider::Tvdb) && item.tvdb_id.is_some() {
            return FixProvider::Tvdb;
        }
        if item.tvdb_id.is_some() {
            return FixProvider::Tvdb;
        }
        if item.tmdb_id.is_some() {
            return FixProvider::Tmdb;
        }
        let meta = metadata_value(item.metadata.as_deref());
        if normalize_id(meta.get("id").or_else(|| meta.get("provider_id"))).is_some() {
            if let Some(source) = source {
                return source;
            }
            if meta
                .get("provider")
                .and_then(Value::as_str)
                .and_then(FixProvider::parse)
                == Some(FixProvider::Tvdb)
            {
                return FixProvider::Tvdb;
            }
        }
        FixProvider::Tmdb
    }

    /// `ProviderSwitch.resolve_library_provider/1`: the TV metadata providers
    /// of the series/mixed libraries the show lives in (directly or through
    /// its episodes), from the library paths hook.
    async fn resolve_library_provider(
        &self,
        item: &media_items::Model,
    ) -> Result<LibraryProvider, FixMatchError> {
        let direct: Vec<Option<DbUuid>> = media_files::Entity::find()
            .select_only()
            .column(media_files::Column::LibraryPathId)
            .filter(media_files::Column::MediaItemId.eq(item.id))
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let episode_ids: Vec<DbUuid> = episodes::Entity::find()
            .select_only()
            .column(episodes::Column::Id)
            .filter(episodes::Column::MediaItemId.eq(item.id))
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let episodic: Vec<Option<DbUuid>> = if episode_ids.is_empty() {
            Vec::new()
        } else {
            media_files::Entity::find()
                .select_only()
                .column(media_files::Column::LibraryPathId)
                .filter(media_files::Column::EpisodeId.is_in(episode_ids))
                .into_tuple()
                .all(self.db.conn())
                .await?
        };
        let ids: HashSet<Uuid> = direct
            .into_iter()
            .chain(episodic)
            .filter_map(|id| id.map(|id| id.0))
            .collect();
        let Some(paths) = &self.paths else {
            return Ok(LibraryProvider::None);
        };
        let mut providers = HashSet::new();
        for id in ids {
            let Some(path) = paths
                .get(&id.to_string())
                .await
                .map_err(FixMatchError::ProviderSwitchFailed)?
            else {
                continue;
            };
            if !matches!(path.r#type.as_str(), "series" | "mixed") {
                continue;
            }
            if let Some(provider) = path
                .tv_metadata_source
                .as_deref()
                .and_then(FixProvider::parse)
            {
                providers.insert(provider);
            }
        }
        match providers.len() {
            0 => Ok(LibraryProvider::None),
            1 => Ok(LibraryProvider::Ok(
                providers.into_iter().next().unwrap_or(FixProvider::Tmdb),
            )),
            _ => Ok(LibraryProvider::Ambiguous),
        }
    }

    /// `ProviderSwitch.provider_refresh_decision/1`: whether refreshing
    /// `item` re-reads its own provider, or its library now uses another one.
    pub async fn provider_refresh_decision(
        &self,
        item: &media_items::Model,
    ) -> Result<RefreshDecision, FixMatchError> {
        let source = item.metadata_source.as_deref();
        let known = source.and_then(FixProvider::parse).is_some();
        if item.r#type != TV_SHOW || (item.metadata_source_pinned && known) {
            return Ok(RefreshDecision::Refetch { ambiguous: false });
        }
        Ok(match self.resolve_library_provider(item).await? {
            LibraryProvider::Ok(library)
                if source.is_some_and(|source| source != library.as_str()) =>
            {
                RefreshDecision::Reidentify {
                    provider: library.as_str(),
                }
            }
            LibraryProvider::Ambiguous => RefreshDecision::Refetch { ambiguous: true },
            LibraryProvider::Ok(_) | LibraryProvider::None => {
                RefreshDecision::Refetch { ambiguous: false }
            }
        })
    }

    /// `ProviderSwitch.pin_for/2`: pin a show when its library has one
    /// provider and the adopted one differs.
    fn pin_for(provider: FixProvider, library: LibraryProvider) -> bool {
        matches!(library, LibraryProvider::Ok(lib) if lib != provider)
    }

    fn target_provider(
        item: &media_items::Model,
        requested: Option<&str>,
        default: FixProvider,
    ) -> Result<FixProvider, FixMatchError> {
        if item.r#type != TV_SHOW {
            return Ok(FixProvider::Tmdb);
        }
        match requested {
            None | Some("") => Ok(default),
            Some(value) => FixProvider::parse(value).ok_or(FixMatchError::InvalidProviderType),
        }
    }

    async fn fix_match_item(
        &self,
        p: &Principal,
        id: &str,
    ) -> Result<media_items::Model, FixMatchError> {
        if !p.can_edit_media() {
            return Err(FixMatchError::NotAllowed);
        }
        let id = Uuid::parse_str(id).map_err(|_| FixMatchError::NotFound)?;
        scope::restrict(media_items::Entity::find_by_id(DbUuid(id)), p)
            .one(self.db.conn())
            .await?
            .ok_or(FixMatchError::NotFound)
    }

    /// The modal's opening state (`FixMatchEvents.open/2`).
    pub async fn fix_match_state(
        &self,
        p: &Principal,
        id: &str,
    ) -> Result<FixMatchState, FixMatchError> {
        let item = self.fix_match_item(p, id).await?;
        let provider = self.fix_match_provider_for(&item).await?;
        Ok(FixMatchState {
            provider: provider.as_str().to_owned(),
            current_provider_id: Self::current_provider_id(&item, provider),
        })
    }

    /// `FixMatch.search/6`: searches `query` on the item's provider (or a
    /// show's toggled one), retrying without the year when that finds
    /// nothing, and drops hits the caller's restrictions hide.
    pub async fn fix_match_search(
        &self,
        p: &Principal,
        id: &str,
        input: &FixMatchSearchInput,
    ) -> Result<FixMatchSearchOutcome, FixMatchError> {
        let item = self.fix_match_item(p, id).await?;
        let default_provider = self.fix_match_provider_for(&item).await?;
        let provider = Self::target_provider(&item, input.provider.as_deref(), default_provider)?;
        let query = input.query.trim();
        if query.is_empty() {
            return Ok(FixMatchSearchOutcome {
                provider: provider.as_str().to_owned(),
                results: Vec::new(),
            });
        }
        let media_type = if item.r#type == TV_SHOW {
            TV_SHOW
        } else {
            MOVIE
        };
        let Some(lookup) = &self.metadata else {
            return Err(FixMatchError::SearchFailed(
                "metadata search unavailable".to_owned(),
            ));
        };
        let results = lookup
            .search(
                provider.as_str(),
                media_type,
                query,
                input.year,
                &p.restrictions,
            )
            .await
            .map_err(|error| FixMatchError::SearchFailed(error.to_string()))?;
        Ok(FixMatchSearchOutcome {
            provider: provider.as_str().to_owned(),
            results: results.into_iter().map(fix_match_result).collect(),
        })
    }

    /// `FixMatch.adopt/5`: re-points `id` at the candidate on its provider (or
    /// a show's toggled one). A movie is rewritten in place with its files
    /// and `.nfo` sidecars; a show goes through the provider switch, which
    /// rebuilds its episodes from the new id and sends their files back to
    /// import. Refuses when another item already holds that id.
    pub async fn fix_match_adopt(
        &self,
        p: &Principal,
        id: &str,
        input: &FixMatchAdoptInput,
    ) -> Result<FixMatchAdoptOutcome, FixMatchError> {
        let item = self.fix_match_item(p, id).await?;
        let default_provider = self.fix_match_provider_for(&item).await?;
        let provider = Self::target_provider(&item, input.provider.as_deref(), default_provider)?;
        let new_id = parse_provider_id(&input.provider_id).ok_or_else(|| {
            if input.provider_id.trim().is_empty() {
                FixMatchError::ProviderIdRequired
            } else {
                FixMatchError::InvalidProviderId
            }
        })?;
        if let Some(candidate_provider) = input
            .candidate_provider
            .as_deref()
            .and_then(FixProvider::parse)
            && candidate_provider != provider
        {
            return Err(FixMatchError::ProviderMismatch {
                candidate: candidate_provider.as_str().to_owned(),
                target: provider.as_str().to_owned(),
            });
        }
        if let Some(holder) = self.provider_id_holder(&item, provider, new_id).await? {
            return Err(FixMatchError::AlreadyInLibrary {
                id: holder.id.0,
                title: holder.title,
                media_type: holder.r#type,
            });
        }
        let updated = if item.r#type == TV_SHOW {
            self.adopt_provider_switch(p, &item, provider, new_id)
                .await?
        } else {
            self.adopt_movie(p, &item, provider, new_id).await?
        };
        Ok(FixMatchAdoptOutcome {
            id: updated.id.0.to_string(),
            title: updated.title.clone(),
            message: format!("Match changed to {}", updated.title),
        })
    }

    /// `FixMatch.holder_of/3`: another item of the same type that already
    /// holds `new_id` on `provider` (merging two items is not something Fix
    /// Match does).
    async fn provider_id_holder(
        &self,
        item: &media_items::Model,
        provider: FixProvider,
        new_id: i64,
    ) -> Result<Option<media_items::Model>, FixMatchError> {
        let Ok(id) = i32::try_from(new_id) else {
            return Ok(None);
        };
        let column = match provider {
            FixProvider::Tmdb => media_items::Column::TmdbId,
            FixProvider::Tvdb => media_items::Column::TvdbId,
        };
        Ok(media_items::Entity::find()
            .filter(media_items::Column::Type.eq(&item.r#type))
            .filter(column.eq(id))
            .filter(media_items::Column::Id.ne(item.id))
            .one(self.db.conn())
            .await?)
    }

    /// `FixMatch.do_adopt/6`'s movie branch: fetch the candidate's metadata,
    /// write its identity fields (`Refresh.write_metadata/5`, without
    /// reclassifying), rewrite the `.nfo` sidecars, and leave files attached.
    async fn adopt_movie(
        &self,
        p: &Principal,
        item: &media_items::Model,
        provider: FixProvider,
        new_id: i64,
    ) -> Result<media_items::Model, FixMatchError> {
        let Some(lookup) = &self.metadata else {
            return Err(FixMatchError::FetchFailed(
                "metadata lookup unavailable".to_owned(),
            ));
        };
        let fetched = lookup
            .fetch_by_ref(provider.as_str(), new_id, MOVIE, false, None)
            .await
            .map_err(|error| FixMatchError::FetchFailed(error.to_string()))?;
        if !writable_within_restrictions(p, &item.r#type, fetched.metadata_json.as_deref()) {
            return Err(FixMatchError::Restricted);
        }
        let id = i32::try_from(new_id).map_err(|_| FixMatchError::InvalidProviderId)?;
        let meta = metadata_value(fetched.metadata_json.as_deref());
        let new_year = extract_year(&meta, fetched.year);
        let new_title = match fetched.title.trim() {
            "" => item.title.clone(),
            _ => fetched.title.clone(),
        };
        let write = IdentityWrite {
            title: Some(new_title.clone()),
            original_title: fetched.original_title.clone(),
            year: new_year,
            imdb_id: fetched.imdb_id.clone(),
            metadata_json: fetched.metadata_json.clone(),
            tmdb_id: (provider == FixProvider::Tmdb).then_some(id),
            tvdb_id: (provider == FixProvider::Tvdb).then_some(id),
            provider_ids: crate::add::ProviderIdWrite::PreserveAndFill,
            metadata_source: None,
            metadata_source_pinned: None,
            clear_season_order: false,
            reclassify: false,
            content_rating_age: content_rating_age(fetched.metadata_json.as_deref()),
            reason: format!("Match changed from {} to {}", item.title, new_title),
            actor_type: "system".to_owned(),
            actor_id: "media_context".to_owned(),
        };
        let updated = self
            .write_identity_update(item.id.0, write)
            .await
            .map_err(|error| FixMatchError::UpdateFailed(error.to_string()))?;
        self.write_media_nfos(item.id.0).await;
        Ok(updated)
    }

    /// `ProviderSwitch.adopt_provider_switch/5`: fetches the new provider's
    /// show and all its seasons before deleting anything, then in one
    /// transaction demotes episode files to import candidates, carries Smart
    /// Space episode keeps to seasons, deletes the old episodes, rewrites the
    /// show's identity (pinning it when the new provider is not its library's,
    /// and resetting `season_order`), recreates the episodes with their
    /// previous season monitoring, verifies every expected episode landed,
    /// and stamps `seasons_refreshed_at`.
    async fn adopt_provider_switch(
        &self,
        p: &Principal,
        item: &media_items::Model,
        target: FixProvider,
        new_id: i64,
    ) -> Result<media_items::Model, FixMatchError> {
        let Some(lookup) = &self.metadata else {
            return Err(FixMatchError::FetchFailed(
                "metadata lookup unavailable".to_owned(),
            ));
        };
        let fetched = lookup
            .fetch_by_ref(target.as_str(), new_id, TV_SHOW, false, None)
            .await
            .map_err(|error| FixMatchError::FetchFailed(error.to_string()))?;
        if !writable_within_restrictions(p, TV_SHOW, fetched.metadata_json.as_deref()) {
            return Err(FixMatchError::Restricted);
        }
        let meta = metadata_value(fetched.metadata_json.as_deref());
        let original_language = meta
            .get("original_language")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let seasons = seasons_from_meta(&meta);
        let mut season_episodes: Vec<(i32, Vec<ProviderEpisode>)> = Vec::new();
        let mut expected_episodes = 0usize;
        for season in seasons {
            if target == FixProvider::Tvdb && season.tvdb_season_id.is_none() {
                return Err(FixMatchError::MissingTvdbSeasonId {
                    season: season.season_number,
                });
            }
            let tvdb_season_id = (target == FixProvider::Tvdb)
                .then_some(season.tvdb_season_id)
                .flatten();
            let episodes = lookup
                .fetch_season(
                    target.as_str(),
                    new_id,
                    season.season_number,
                    tvdb_season_id,
                    original_language.as_deref(),
                )
                .await
                .map_err(|error| FixMatchError::SeasonFetchFailed {
                    season: season.season_number,
                    reason: error.to_string(),
                })?;
            expected_episodes += episodes.len();
            season_episodes.push((season.season_number, episodes));
        }
        if expected_episodes == 0 {
            return Err(FixMatchError::NoEpisodes);
        }
        let library_provider = self.resolve_library_provider(item).await?;
        let pinned = Self::pin_for(target, library_provider);
        let id = i32::try_from(new_id).map_err(|_| FixMatchError::InvalidProviderId)?;
        let new_year = extract_year(&meta, fetched.year);
        let write = IdentityWrite {
            title: Some(fetched.title.clone()),
            original_title: fetched.original_title.clone(),
            year: new_year,
            imdb_id: fetched.imdb_id.clone(),
            metadata_json: fetched.metadata_json.clone(),
            tmdb_id: (target == FixProvider::Tmdb).then_some(id),
            tvdb_id: (target == FixProvider::Tvdb).then_some(id),
            provider_ids: crate::add::ProviderIdWrite::Replace,
            metadata_source: Some(target.as_str().to_owned()),
            metadata_source_pinned: Some(pinned),
            clear_season_order: true,
            reclassify: false,
            content_rating_age: content_rating_age(fetched.metadata_json.as_deref()),
            reason: format!("Provider switched to {}", target.as_str()),
            actor_type: "system".to_owned(),
            actor_id: "media_context".to_owned(),
        };
        let request = ProviderSwitchRequest {
            item_id: item.id.0,
            write: write.clone(),
            season_episodes,
            expected_episodes,
        };
        let abort: Arc<Mutex<Option<FixMatchError>>> = Arc::new(Mutex::new(None));
        let abort_for_txn = abort.clone();
        let lib = self.clone();
        let db = self.db.clone();
        let result = db
            .write_txn(move |txn| {
                let abort = abort_for_txn.clone();
                let request = request.clone_for_txn();
                Box::pin(async move { run_provider_switch_txn(&lib, txn, &request, &abort).await })
            })
            .await;
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(error) => {
                let semantic = abort.lock().ok().and_then(|mut slot| slot.take());
                if let Some(semantic) = semantic {
                    return Err(semantic);
                }
                return Err(FixMatchError::Db(error));
            }
        };
        Ok(self.publish_identity_write(outcome, &write))
    }
}

impl ProviderSwitchRequest {
    fn clone_for_txn(&self) -> Self {
        Self {
            item_id: self.item_id,
            write: self.write.clone(),
            season_episodes: self.season_episodes.clone(),
            expected_episodes: self.expected_episodes,
        }
    }
}

/// The monitoring the episode rows of a provider switch hold, read before the
/// switch wipes them, so an unmonitored season stays that way. The `future`
/// and `first_episode` modes pick episodes within a season, so they need each
/// episode's flag.
struct ErasedMonitoring {
    by_season: HashMap<i32, bool>,
    by_episode: HashMap<(i32, i32), bool>,
}

impl ErasedMonitoring {
    async fn read(txn: &sea_orm::DatabaseTransaction, show: DbUuid) -> Result<Self, DbError> {
        let flags: Vec<(i32, i32, Option<bool>)> = episodes::Entity::find()
            .select_only()
            .column(episodes::Column::SeasonNumber)
            .column(episodes::Column::EpisodeNumber)
            .column(episodes::Column::Monitored)
            .filter(episodes::Column::MediaItemId.eq(show))
            .into_tuple()
            .all(txn)
            .await?;
        let mut erased = ErasedMonitoring {
            by_season: HashMap::new(),
            by_episode: HashMap::new(),
        };
        for (season, episode, flag) in flags {
            let on = flag == Some(true);
            erased.by_episode.insert((season, episode), on);
            *erased.by_season.entry(season).or_insert(false) |= on;
        }
        Ok(erased)
    }

    /// Writes the new provider's episodes with the monitoring they had.
    async fn rebuild(
        &self,
        txn: &sea_orm::DatabaseTransaction,
        show: &media_items::Model,
        seasons: &[(i32, Vec<ProviderEpisode>)],
        now: UtcSeconds,
    ) -> Result<(), DbError> {
        let mode = NewSeasons::stored(show.monitor_new_seasons.as_deref());
        let watched = show.monitored != Some(false);
        let by_episode = matches!(mode, NewSeasons::Future | NewSeasons::FirstEpisode);
        let today = now.get().date_naive();
        let aired = Aired::of_provider(seasons.iter().flat_map(|(_, eps)| eps), today);
        // `first_episode` had no episode to pick from, so it picks one now.
        let first = (mode == NewSeasons::FirstEpisode
            && !self.by_episode.keys().any(|(season, _)| *season > 0))
        .then(|| {
            seasons
                .iter()
                .flat_map(|(_, eps)| eps)
                .filter(|ep| ep.season_number > 0)
                .map(|ep| (ep.season_number, ep.episode_number))
                .min()
        })
        .flatten();
        for (season, eps) in seasons {
            if by_episode && *season > 0 {
                for ep in eps {
                    let monitor = self
                        .by_episode
                        .get(&(ep.season_number, ep.episode_number))
                        .copied()
                        .unwrap_or_else(|| {
                            watched
                                && (first == Some((ep.season_number, ep.episode_number))
                                    || (mode == NewSeasons::FirstEpisode
                                        && (ep.season_number, ep.episode_number) == PREMIERE)
                                    || (mode == NewSeasons::Future
                                        && aired.is_future(
                                            ep.season_number,
                                            ep.episode_number,
                                            ep.air_date,
                                            today,
                                        )))
                        });
                    let ep = std::slice::from_ref(ep);
                    upsert_episodes_txn(txn, show, ep, now, Some(monitor)).await?;
                }
                continue;
            }
            let monitor = self
                .by_season
                .get(season)
                .copied()
                .unwrap_or(watched && *season > 0 && mode == NewSeasons::All);
            upsert_episodes_txn(txn, show, eps, now, Some(monitor)).await?;
        }
        Ok(())
    }
}

async fn run_provider_switch_txn(
    lib: &Library,
    txn: &sea_orm::DatabaseTransaction,
    request: &ProviderSwitchRequest,
    abort: &Arc<Mutex<Option<FixMatchError>>>,
) -> Result<crate::add::IdentityWriteOutcome, DbError> {
    let Some(current) = media_items::Entity::find_by_id(DbUuid(request.item_id))
        .one(txn)
        .await?
    else {
        return Err(abort_db(abort, FixMatchError::NotFound));
    };
    let monitoring = ErasedMonitoring::read(txn, current.id).await?;
    let episode_rows = episodes::Entity::find()
        .filter(episodes::Column::MediaItemId.eq(current.id))
        .order_by_asc(episodes::Column::Id)
        .all(txn)
        .await?;
    let now = UtcSeconds::new(lib.clock.now());
    for episode in &episode_rows {
        demote_episode_files(lib, txn, &current, episode, now, abort).await?;
    }
    if let Some(keeps) = &lib.episode_keeps
        && let Err(error) = keeps.carry_to_seasons(txn, request.item_id).await
    {
        return Err(abort_db(
            abort,
            FixMatchError::ProviderSwitchFailed(format!("Smart Space keeps: {error}")),
        ));
    }
    episodes::Entity::delete_many()
        .filter(episodes::Column::MediaItemId.eq(current.id))
        .exec(txn)
        .await?;
    let outcome = match write_identity_txn(txn, request.item_id, &request.write, now).await {
        Ok(Some(outcome)) => outcome,
        Ok(None) => return Err(abort_db(abort, FixMatchError::NotFound)),
        Err(error) => {
            return Err(abort_db(
                abort,
                FixMatchError::ProviderSwitchFailed(error.to_string()),
            ));
        }
    };
    let updated = &outcome.saved;
    monitoring
        .rebuild(txn, updated, &request.season_episodes, now)
        .await?;
    let actual: u64 = episodes::Entity::find()
        .filter(episodes::Column::MediaItemId.eq(updated.id))
        .count(txn)
        .await?;
    let actual = usize::try_from(actual).unwrap_or(usize::MAX);
    if actual < request.expected_episodes {
        return Err(abort_db(
            abort,
            FixMatchError::IncompleteEpisodeRecreation {
                expected: request.expected_episodes,
                actual,
            },
        ));
    }
    media_items::Entity::update_many()
        .col_expr(
            media_items::Column::SeasonsRefreshedAt,
            Expr::value(Some(now)),
        )
        .filter(media_items::Column::Id.eq(updated.id))
        .exec(txn)
        .await?;
    Ok(outcome)
}

fn fix_match_result(result: ProviderSearchResult) -> FixMatchResult {
    FixMatchResult {
        provider_id: result.provider_id,
        provider: result.provider,
        media_type: result.media_type,
        title: result.title,
        year: result.year,
        poster_path: result.poster_path,
    }
}

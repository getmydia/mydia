//! `Mydia.Upgrades`: automatic upgrade eligibility, pacing, candidate
//! filtering and the post-import finalize decision.
//!
//! Eligibility lives here in the `library` slice because it is mostly
//! `media_items`/`episodes`/`media_files` reads and `quality` scoring; the
//! two cross-slice inputs it needs come in through hooks in `hooks.rs`:
//! `UpgradeBackoffs` (implemented by `indexers`, which owns
//! `search_backoffs`) and `UpgradeDownloads` (implemented by `downloads`,
//! which owns `downloads` and `release_blacklist`). `indexers`'
//! `UpgradeSweep` and upgrade search modes call the public helpers below;
//! `library_api` registers the indexers `UpgradeFinalize` hook provider,
//! which delegates to [`Library::finalize_upgrade`].

pub mod files;
pub mod reasons;

use std::collections::{BTreeSet, HashMap, HashSet};

use chrono::{DateTime, Duration, SubsecRound as _, Utc};
use mydia_config::SettingKind;
use mydia_db::dialect::{ScanOrder as _, comparable_timestamp};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_quality::comparator::{
    ComparatorProfile, clears_margin, is_below_cutoff, score_file, score_file_with_breakdown,
};
use mydia_quality::languages::{
    AudioLanguagePolicy, FileLanguages, LanguageComparison, LanguagePolicySource, ReleaseLanguages,
    canonical, compare_languages, none_preferred,
};
use mydia_quality::standards::ComponentScores;
use mydia_quality::{MediaFileInput, MediaType, QualityProfileView, UpgradeReason};
use sea_orm::sea_query::{Expr, ExprTrait as _, SelectStatement};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, IntoActiveModel as _,
    PaginatorTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _, QueryTrait as _, Set,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::entities::{episodes, media_file_episodes, media_files, media_items};
use crate::hooks::{EpisodeSeasonKey, UpgradeDownloadInfo};
use crate::trash::{TrashError, TrashReason};
use crate::{Library, LibraryError};

use files::{detect_file_languages_row, gap_for_row, media_file_input};
pub use reasons::ReasonKind;
use reasons::bucket;

/// Over-fetch factor. Most candidate rows will already be above cutoff, so
/// fetching exactly `limit` rows would routinely return a near-empty batch.
const OVERFETCH: u64 = 5;

/// A resource whose language search has failed for this long stops being
/// searched. A dub that has not appeared in three months is not arriving on
/// the next daily sweep, and every search for it costs an indexer query.
pub const LANGUAGE_GIVE_UP_DAYS: i64 = 90;

const GIVE_UP_SECONDS: i64 = LANGUAGE_GIVE_UP_DAYS * 86_400;

/// One upgrade candidate (a movie or an episode with the current file the
/// quality or language path judges).
#[derive(Debug, Clone, PartialEq)]
pub struct UpgradeCandidate {
    /// The movie's id, or an episode's parent show id.
    pub media_item_id: Uuid,
    /// The episode's id for an episode candidate; `None` for a movie.
    pub episode_id: Option<Uuid>,
    /// The episode's season number for an episode candidate.
    pub season_number: Option<i32>,
    pub media_file_id: Uuid,
    pub score: f64,
    /// Why this candidate was found: quality, language, or both after a
    /// merge.
    pub reasons: Vec<UpgradeReason>,
}

/// The stored file a search or finalize job works against.
#[derive(Debug, Clone)]
pub struct UpgradeMediaFile {
    pub id: Uuid,
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub trashed: bool,
    pub input: MediaFileInput,
}

/// The outcome of [`Library::finalize_upgrade`]
/// (`Upgrades.finalize_upgrade/1`'s `{:ok, atom}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinalizeOutcome {
    Upgraded,
    Rejected,
    Orphaned,
    Noop,
    Unscorable,
}

impl FinalizeOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            FinalizeOutcome::Upgraded => "upgraded",
            FinalizeOutcome::Rejected => "rejected",
            FinalizeOutcome::Orphaned => "orphaned",
            FinalizeOutcome::Noop => "noop",
            FinalizeOutcome::Unscorable => "unscorable",
        }
    }
}

/// The comparison recorded in the activity trail for a finalize decision.
#[derive(Debug, Clone)]
struct UpgradeComparison {
    old_score: f64,
    new_score: f64,
    delta: f64,
    old_breakdown: ComponentScores,
    new_breakdown: ComponentScores,
    reason: UpgradeReason,
    old_audio_languages: Vec<String>,
    new_audio_languages: Vec<String>,
}

/// The new file's audio languages as finalize judges them: ffprobe tags
/// when it has them, else the release title's detection, with the guessed
/// (`assumed`) case kept distinct so it can be discounted.
enum NewFileLanguages {
    Known(FileLanguages),
    Unknown,
    Assumed(Vec<String>),
}

fn metadata_json(metadata: Option<&str>) -> Value {
    metadata
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .unwrap_or(Value::Null)
}

fn original_language(metadata: Option<&str>) -> Option<String> {
    metadata_json(metadata)
        .get("original_language")
        .and_then(Value::as_str)
        .filter(|language| !language.is_empty())
        .map(str::to_owned)
}

fn spoken_languages(metadata: Option<&str>) -> Vec<String> {
    let metadata = metadata_json(metadata);
    let Some(languages) = metadata.get("spoken_languages").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for language in languages {
        let Some(code) = language.as_str() else {
            continue;
        };
        if let Some(canonical) = canonical(Some(code))
            && !out.contains(&canonical)
        {
            out.push(canonical);
        }
    }
    out
}

/// `Upgrades.upgrade_policy/2`'s logic over the metadata string, the item's
/// `download_audio_language` override and the server's
/// `downloads.audio_language` choice. `server_language` is `None` only when
/// there is no server preference (Elixir's test keyword option).
pub fn upgrade_policy_with_server(
    metadata: Option<&str>,
    download_audio_language: Option<&str>,
    server_language: Option<&str>,
) -> AudioLanguagePolicy {
    let original = original_language(metadata);
    let (choice, source) = match download_audio_language {
        Some(choice) => (Some(choice), LanguagePolicySource::Show),
        None => (server_language, LanguagePolicySource::Server),
    };
    let policy = AudioLanguagePolicy::new(
        AudioLanguagePolicy::expand(choice),
        source,
        original.as_deref(),
    );
    if policy.source != LanguagePolicySource::Server || policy.languages.is_empty() {
        return policy;
    }
    let spoken = mismatched_spoken_languages(metadata, &policy);
    let mut languages = policy.languages.clone();
    for extra in std::iter::once("en".to_owned()).chain(spoken) {
        if !languages.contains(&extra) {
            languages.push(extra);
        }
    }
    AudioLanguagePolicy {
        languages,
        ..policy
    }
}

/// The item's canonical spoken languages when its original language is
/// known and not among them, otherwise none.
fn mismatched_spoken_languages(
    metadata: Option<&str>,
    policy: &AudioLanguagePolicy,
) -> Vec<String> {
    let Some(original) = policy.original_language.as_deref() else {
        return Vec::new();
    };
    let spoken = spoken_languages(metadata);
    if spoken.iter().any(|language| language == original) {
        Vec::new()
    } else {
        spoken
    }
}

fn round1(delta: f64) -> f64 {
    (delta * 10.0).round() / 10.0
}

fn download_id_for(row: &media_files::Model) -> Option<Uuid> {
    metadata_json(row.metadata.as_deref())
        .get("imported_from_download_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
}

fn analyzed_condition() -> sea_orm::Condition {
    sea_orm::Condition::all()
        .add(media_files::Column::TrashedAt.is_null())
        .add(media_files::Column::ExtraKind.is_null())
        .add(media_files::Column::AnalyzedAt.is_not_null())
}

fn analyzed_movie_ids() -> SelectStatement {
    media_files::Entity::find()
        .select_only()
        .column(media_files::Column::MediaItemId)
        .filter(analyzed_condition())
        .filter(media_files::Column::MediaItemId.is_not_null())
        .distinct()
        .into_query()
}

fn analyzed_episode_ids() -> SelectStatement {
    media_files::Entity::find()
        .select_only()
        .column(media_files::Column::EpisodeId)
        .filter(analyzed_condition())
        .filter(media_files::Column::EpisodeId.is_not_null())
        .distinct()
        .into_query()
}

fn best_file<'a>(
    files: &'a [media_files::Model],
    profile: &QualityProfileView,
    media_type: MediaType,
) -> Option<(&'a media_files::Model, f64)> {
    let comparator = profile.as_comparator();
    let mut best: Option<(&media_files::Model, f64)> = None;
    for file in files {
        let input = media_file_input(file);
        let Some(score) = score_file(&input, &comparator, media_type) else {
            continue;
        };
        if best.is_none_or(|(_, best_score)| score > best_score) {
            best = Some((file, score));
        }
    }
    best
}

fn profile_views_comparable(profile: &QualityProfileView) -> ComparatorProfile {
    profile.as_comparator()
}

impl Library {
    fn upgrade_error(error: impl std::fmt::Display) -> LibraryError {
        LibraryError::Upgrades(error.to_string())
    }

    /// The server's `downloads.audio_language` choice (`AudioLanguagePolicy.server_language/0`).
    pub(crate) fn server_language(&self) -> String {
        let Some(config) = self.config() else {
            return "original".to_owned();
        };
        let value = config
            .resolve(
                "downloads.audio_language",
                &SettingKind::String,
                &["DOWNLOAD_AUDIO_LANGUAGE"],
            )
            .value
            .and_then(|value| value.as_str().map(str::to_owned))
            .filter(|value| !value.trim().is_empty());
        value.unwrap_or_else(|| "original".to_owned())
    }

    /// The upgrade audio-language policy for a stored media item
    /// (`Upgrades.upgrade_policy/2`).
    pub(crate) fn upgrade_policy_for_row(&self, item: &media_items::Model) -> AudioLanguagePolicy {
        let server = self.server_language();
        upgrade_policy_with_server(
            item.metadata.as_deref(),
            item.download_audio_language.as_deref(),
            Some(server.as_str()),
        )
    }

    /// The upgrade audio-language policy of media item `media_item_id`, or
    /// `None` when the item does not exist.
    pub async fn upgrade_policy_for(
        &self,
        media_item_id: Uuid,
    ) -> Result<Option<AudioLanguagePolicy>, LibraryError> {
        let Some(item) = media_items::Entity::find_by_id(DbUuid(media_item_id))
            .one(self.db.conn())
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(self.upgrade_policy_for_row(&item)))
    }

    /// `QualityProfileResolver.resolve/1`: the item's own quality profile,
    /// else the instance default, else `None`.
    async fn resolve_profile_for_row(
        &self,
        item: &media_items::Model,
    ) -> Result<Option<QualityProfileView>, LibraryError> {
        let Some(directory) = &self.quality else {
            tracing::warn!(
                media_item_id = %item.id.0,
                "QualityDirectory is not registered; no quality profile resolves"
            );
            return Ok(None);
        };
        if let Some(profile_id) = item.quality_profile_id {
            match directory.get_profile(profile_id.0).await {
                Ok(Some(profile)) => return Ok(Some(profile)),
                Ok(None) | Err(mydia_quality::QualityError::ProfileNotFound) => {}
                Err(error) => return Err(Self::upgrade_error(error)),
            }
        }
        match directory.get_default_profile().await {
            Ok(Some(profile)) => {
                tracing::info!(
                    media_item_id = %item.id.0,
                    quality_profile = %profile.name,
                    "Media item has no quality profile, ranking against the instance default"
                );
                Ok(Some(profile))
            }
            Ok(None) => {
                tracing::warn!(
                    media_item_id = %item.id.0,
                    "Media item has no quality profile and no instance default is configured, searching with no size or resolution bounds"
                );
                Ok(None)
            }
            Err(error) => Err(Self::upgrade_error(error)),
        }
    }

    /// The quality profile a media item's upgrade checks resolve to
    /// (`QualityProfileResolver.resolve/1`), or `None` when the item is gone
    /// or has no profile and no instance default.
    pub async fn resolve_upgrade_profile(
        &self,
        media_item_id: Uuid,
    ) -> Result<Option<QualityProfileView>, LibraryError> {
        let Some(item) = media_items::Entity::find_by_id(DbUuid(media_item_id))
            .one(self.db.conn())
            .await?
        else {
            return Ok(None);
        };
        self.resolve_profile_for_row(&item).await
    }

    async fn occupying_media_item_ids(&self) -> Result<Vec<Uuid>, LibraryError> {
        let Some(hook) = &self.upgrade_downloads else {
            return Ok(Vec::new());
        };
        let ids = hook
            .occupying_media_item_ids()
            .await
            .map_err(Self::upgrade_error)?;
        Ok(ids.into_iter().collect())
    }

    async fn occupying_episode_ids(&self) -> Result<Vec<Uuid>, LibraryError> {
        let Some(hook) = &self.upgrade_downloads else {
            return Ok(Vec::new());
        };
        let ids = hook
            .occupying_episode_ids()
            .await
            .map_err(Self::upgrade_error)?;
        Ok(ids.into_iter().collect())
    }

    async fn backed_off_ids(
        &self,
        resource_type: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<Uuid>, LibraryError> {
        let Some(hook) = &self.upgrade_backoffs else {
            return Ok(Vec::new());
        };
        hook.backing_off_ids(resource_type, now)
            .await
            .map_err(Self::upgrade_error)
    }

    async fn given_up_ids(
        &self,
        resource_type: &str,
        now: DateTime<Utc>,
    ) -> Result<Vec<Uuid>, LibraryError> {
        let Some(hook) = &self.upgrade_backoffs else {
            return Ok(Vec::new());
        };
        let cutoff = now.trunc_subsecs(0) - Duration::seconds(GIVE_UP_SECONDS);
        hook.given_up_ids(resource_type, cutoff)
            .await
            .map_err(Self::upgrade_error)
    }

    async fn analyzed_files_by_items(
        &self,
        item_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<media_files::Model>>, LibraryError> {
        let mut out: HashMap<Uuid, Vec<media_files::Model>> = HashMap::new();
        for chunk in item_ids.chunks(500) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let rows = media_files::Entity::find()
                .filter(analyzed_condition())
                .filter(media_files::Column::MediaItemId.is_in(keys))
                .order_by_stored(
                    self.db.backend(),
                    media_files::Entity,
                    media_files::Column::InsertedAt,
                    media_files::Column::Id,
                )
                .all(self.db.conn())
                .await?;
            for row in rows {
                if let Some(item_id) = row.media_item_id {
                    out.entry(item_id.0).or_default().push(row);
                }
            }
        }
        Ok(out)
    }

    /// Episode files through `media_file_episodes` (Elixir's `many_to_many`
    /// `Episode.media_files` preload), filtered to analyzed, untrashed,
    /// non-extra files and ordered by file id.
    async fn analyzed_files_by_episodes(
        &self,
        episode_ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<media_files::Model>>, LibraryError> {
        let mut out: HashMap<Uuid, Vec<media_files::Model>> = HashMap::new();
        let mut links: Vec<(DbUuid, DbUuid)> = Vec::new();
        for chunk in episode_ids.chunks(500) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let rows: Vec<(DbUuid, DbUuid)> = media_file_episodes::Entity::find()
                .select_only()
                .column(media_file_episodes::Column::MediaFileId)
                .column(media_file_episodes::Column::EpisodeId)
                .filter(media_file_episodes::Column::EpisodeId.is_in(keys))
                .into_tuple()
                .all(self.db.conn())
                .await?;
            links.extend(rows);
        }
        let file_ids: HashSet<Uuid> = links.iter().map(|(file, _)| file.0).collect();
        if file_ids.is_empty() {
            return Ok(out);
        }
        let mut files: HashMap<Uuid, media_files::Model> = HashMap::new();
        let all_ids: Vec<Uuid> = file_ids.into_iter().collect();
        for chunk in all_ids.chunks(500) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            for row in media_files::Entity::find()
                .filter(analyzed_condition())
                .filter(media_files::Column::Id.is_in(keys))
                .order_by_asc(media_files::Column::Id)
                .all(self.db.conn())
                .await?
            {
                files.insert(row.id.0, row);
            }
        }
        for (file_id, episode_id) in links {
            if let Some(file) = files.get(&file_id.0) {
                let entry = out.entry(episode_id.0).or_default();
                if !entry.iter().any(|existing| existing.id.0 == file_id.0) {
                    entry.push(file.clone());
                }
            }
        }
        for rows in out.values_mut() {
            rows.sort_by_key(|row| row.id.0);
        }
        Ok(out)
    }

    async fn items_by_ids(
        &self,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, media_items::Model>, LibraryError> {
        let mut out = HashMap::new();
        for chunk in ids.chunks(500) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            for row in media_items::Entity::find()
                .filter(media_items::Column::Id.is_in(keys))
                .all(self.db.conn())
                .await?
            {
                out.insert(row.id.0, row);
            }
        }
        Ok(out)
    }

    fn movie_candidate(
        item: &media_items::Model,
        files: &[media_files::Model],
        profile: &QualityProfileView,
    ) -> Option<UpgradeCandidate> {
        let (file, score) = best_file(files, profile, MediaType::Movie)?;
        let input = media_file_input(file);
        if !is_below_cutoff(&input, &profile.as_comparator(), MediaType::Movie) {
            return None;
        }
        Some(UpgradeCandidate {
            media_item_id: item.id.0,
            episode_id: None,
            season_number: None,
            media_file_id: file.id.0,
            score,
            reasons: vec![UpgradeReason::Quality],
        })
    }

    fn episode_candidate(
        episode: &episodes::Model,
        files: &[media_files::Model],
        profile: &QualityProfileView,
    ) -> Option<UpgradeCandidate> {
        let (file, score) = best_file(files, profile, MediaType::Episode)?;
        let input = media_file_input(file);
        if !is_below_cutoff(&input, &profile.as_comparator(), MediaType::Episode) {
            return None;
        }
        Some(UpgradeCandidate {
            media_item_id: episode.media_item_id.0,
            episode_id: Some(episode.id.0),
            season_number: Some(episode.season_number),
            media_file_id: file.id.0,
            score,
            reasons: vec![UpgradeReason::Quality],
        })
    }

    fn language_gap<'a>(
        &self,
        item: &media_items::Model,
        files: &'a [media_files::Model],
        profile: &QualityProfileView,
        media_type: MediaType,
    ) -> Option<(&'a media_files::Model, f64)> {
        let (file, score) = best_file(files, profile, media_type)?;
        let policy = self.upgrade_policy_for_row(item);
        if gap_for_row(Some(&policy), file) {
            Some((file, score))
        } else {
            None
        }
    }

    fn order_nulls_first(
        backend: mydia_db::Backend,
        column: sea_orm::sea_query::SimpleExpr,
    ) -> (
        sea_orm::sea_query::SimpleExpr,
        sea_orm::sea_query::SimpleExpr,
    ) {
        (
            column.clone().is_null(),
            comparable_timestamp(backend, column),
        )
    }

    fn limit_page(limit: u64) -> u64 {
        limit.saturating_mul(OVERFETCH)
    }

    /// `Upgrades.eligible_movies/1`: up to `limit` below-cutoff movies in
    /// staleness order.
    pub async fn eligible_movies(&self, limit: u64) -> Result<Vec<UpgradeCandidate>, LibraryError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let now = self.clock.now();
        let occupying = self.occupying_media_item_ids().await?;
        let backed_off = self.backed_off_ids("movie_upgrade", now).await?;
        let backend = self.db.backend();
        let mut query = media_items::Entity::find()
            .filter(media_items::Column::Type.eq("movie"))
            .filter(media_items::Column::Monitored.eq(true))
            .filter(media_items::Column::Id.in_subquery(analyzed_movie_ids()));
        if !occupying.is_empty() {
            query = query.filter(
                media_items::Column::Id
                    .is_not_in(occupying.into_iter().map(DbUuid).collect::<Vec<_>>()),
            );
        }
        if !backed_off.is_empty() {
            query = query.filter(
                media_items::Column::Id
                    .is_not_in(backed_off.into_iter().map(DbUuid).collect::<Vec<_>>()),
            );
        }
        let (null_rank, staleness) = Self::order_nulls_first(
            backend,
            Expr::col((media_items::Entity, media_items::Column::LastUpgradeCheckAt)),
        );
        let rows = query
            .order_by(null_rank, sea_orm::Order::Desc)
            .order_by(staleness, sea_orm::Order::Asc)
            .order_by_asc(media_items::Column::Id)
            .limit(Self::limit_page(limit))
            .all(self.db.conn())
            .await?;
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id.0).collect();
        let files = self.analyzed_files_by_items(&ids).await?;
        let mut profiles: HashMap<Uuid, Option<QualityProfileView>> = HashMap::new();
        let mut candidates = Vec::new();
        for item in rows {
            let profile = if let Some(profile) = profiles.get(&item.id.0) {
                profile.clone()
            } else {
                let resolved = self.resolve_profile_for_row(&item).await?;
                profiles.insert(item.id.0, resolved.clone());
                resolved
            };
            let Some(profile) = profile else {
                continue;
            };
            let item_files = files.get(&item.id.0).map_or(&[][..], Vec::as_slice);
            if let Some(candidate) = Self::movie_candidate(&item, item_files, &profile) {
                candidates.push(candidate);
                if candidates.len() as u64 >= limit {
                    break;
                }
            }
        }
        Ok(candidates)
    }

    /// `Upgrades.eligible_episodes/1`: below-cutoff episodes in staleness
    /// order. `limit` sizes the SQL over-fetch page only; the result is not
    /// truncated (a season pack turns many episodes into one search).
    pub async fn eligible_episodes(
        &self,
        limit: u64,
    ) -> Result<Vec<UpgradeCandidate>, LibraryError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let now = self.clock.now();
        let occupying = self.occupying_episode_ids().await?;
        let backed_off = self.backed_off_ids("episode_upgrade", now).await?;
        let backend = self.db.backend();
        let monitored_items = media_items::Entity::find()
            .select_only()
            .column(media_items::Column::Id)
            .filter(media_items::Column::Monitored.eq(true))
            .into_query();
        let mut query = episodes::Entity::find()
            .filter(episodes::Column::Monitored.eq(true))
            .filter(episodes::Column::MediaItemId.in_subquery(monitored_items))
            .filter(episodes::Column::Id.in_subquery(analyzed_episode_ids()));
        if !occupying.is_empty() {
            query = query.filter(
                episodes::Column::Id
                    .is_not_in(occupying.into_iter().map(DbUuid).collect::<Vec<_>>()),
            );
        }
        if !backed_off.is_empty() {
            query = query.filter(
                episodes::Column::Id
                    .is_not_in(backed_off.into_iter().map(DbUuid).collect::<Vec<_>>()),
            );
        }
        let (null_rank, staleness) = Self::order_nulls_first(
            backend,
            Expr::col((episodes::Entity, episodes::Column::LastUpgradeCheckAt)),
        );
        let mut rows = query
            .order_by(null_rank, sea_orm::Order::Desc)
            .order_by(staleness, sea_orm::Order::Asc)
            .order_by_asc(episodes::Column::Id)
            .limit(Self::limit_page(limit))
            .all(self.db.conn())
            .await?;

        // `Queue.reject_episodes_in_active_season_packs/1`.
        if let Some(hook) = &self.upgrade_downloads {
            let keys: Vec<EpisodeSeasonKey> = rows
                .iter()
                .map(|episode| EpisodeSeasonKey {
                    episode_id: episode.id.0,
                    media_item_id: episode.media_item_id.0,
                    season_number: episode.season_number,
                })
                .collect();
            let covered = hook
                .episodes_in_active_season_packs(&keys)
                .await
                .map_err(Self::upgrade_error)?;
            rows.retain(|episode| !covered.contains(&episode.id.0));
        }

        let episode_ids: Vec<Uuid> = rows.iter().map(|row| row.id.0).collect();
        let files = self.analyzed_files_by_episodes(&episode_ids).await?;
        let show_ids: Vec<Uuid> = rows
            .iter()
            .map(|episode| episode.media_item_id.0)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let shows = self.items_by_ids(&show_ids).await?;
        let mut profiles: HashMap<Uuid, Option<QualityProfileView>> = HashMap::new();
        for show in shows.values() {
            let resolved = self.resolve_profile_for_row(show).await?;
            profiles.insert(show.id.0, resolved);
        }
        let mut candidates = Vec::new();
        for episode in rows {
            let Some(profile) = profiles.get(&episode.media_item_id.0).cloned().flatten() else {
                continue;
            };
            let episode_files = files.get(&episode.id.0).map_or(&[][..], Vec::as_slice);
            if let Some(candidate) = Self::episode_candidate(&episode, episode_files, &profile) {
                candidates.push(candidate);
            }
        }
        Ok(candidates)
    }

    /// `Upgrades.language_eligible_movies/2`: movies whose current file
    /// misses the preferred audio language. Every scanned row without a gap
    /// is stamped `last_language_check_at`; candidates are left for the
    /// sweep.
    pub async fn language_eligible_movies(
        &self,
        limit: u64,
        media_item_id: Option<Uuid>,
    ) -> Result<Vec<UpgradeCandidate>, LibraryError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let now = self.clock.now();
        let bucket = bucket(ReasonKind::Movie, UpgradeReason::Language);
        let occupying = self.occupying_media_item_ids().await?;
        let backed_off = self.backed_off_ids(bucket, now).await?;
        let given_up = self.given_up_ids(bucket, now).await?;
        let backend = self.db.backend();
        let mut query = media_items::Entity::find()
            .filter(media_items::Column::Type.eq("movie"))
            .filter(media_items::Column::Monitored.eq(true))
            .filter(media_items::Column::Id.in_subquery(analyzed_movie_ids()));
        if let Some(id) = media_item_id {
            query = query.filter(media_items::Column::Id.eq(DbUuid(id)));
        }
        if !occupying.is_empty() {
            query = query.filter(
                media_items::Column::Id
                    .is_not_in(occupying.into_iter().map(DbUuid).collect::<Vec<_>>()),
            );
        }
        for excluded in [backed_off, given_up] {
            if !excluded.is_empty() {
                query = query.filter(
                    media_items::Column::Id
                        .is_not_in(excluded.into_iter().map(DbUuid).collect::<Vec<_>>()),
                );
            }
        }
        let (null_rank, staleness) = Self::order_nulls_first(
            backend,
            Expr::col((
                media_items::Entity,
                media_items::Column::LastLanguageCheckAt,
            )),
        );
        let rows = query
            .order_by(null_rank, sea_orm::Order::Desc)
            .order_by(staleness, sea_orm::Order::Asc)
            .order_by_asc(media_items::Column::Id)
            .limit(Self::limit_page(limit))
            .all(self.db.conn())
            .await?;
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id.0).collect();
        let files = self.analyzed_files_by_items(&ids).await?;
        let mut candidates = Vec::new();
        let mut clean_ids = Vec::new();
        for item in rows {
            let Some(profile) = self.resolve_profile_for_row(&item).await? else {
                clean_ids.push(item.id.0);
                continue;
            };
            let item_files = files.get(&item.id.0).map_or(&[][..], Vec::as_slice);
            match self.language_gap(&item, item_files, &profile, MediaType::Movie) {
                Some((file, score)) => candidates.push(UpgradeCandidate {
                    media_item_id: item.id.0,
                    episode_id: None,
                    season_number: None,
                    media_file_id: file.id.0,
                    score,
                    reasons: vec![UpgradeReason::Language],
                }),
                None => clean_ids.push(item.id.0),
            }
        }
        self.stamp_language_checked(ReasonKind::Movie, &clean_ids)
            .await?;
        candidates.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(candidates)
    }

    /// `Upgrades.language_eligible_episodes/2`: episodes whose current file
    /// misses the preferred audio language. The result is not truncated.
    #[allow(
        clippy::too_many_lines,
        reason = "one Elixir function with its query, active-pack filter, preloads and gap split"
    )]
    pub async fn language_eligible_episodes(
        &self,
        limit: u64,
        media_item_id: Option<Uuid>,
    ) -> Result<Vec<UpgradeCandidate>, LibraryError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let now = self.clock.now();
        let bucket = bucket(ReasonKind::Episode, UpgradeReason::Language);
        let occupying = self.occupying_episode_ids().await?;
        let backed_off = self.backed_off_ids(bucket, now).await?;
        let given_up = self.given_up_ids(bucket, now).await?;
        let backend = self.db.backend();
        let monitored_items = media_items::Entity::find()
            .select_only()
            .column(media_items::Column::Id)
            .filter(media_items::Column::Monitored.eq(true))
            .into_query();
        let mut query = episodes::Entity::find()
            .filter(episodes::Column::Monitored.eq(true))
            .filter(episodes::Column::MediaItemId.in_subquery(monitored_items))
            .filter(episodes::Column::Id.in_subquery(analyzed_episode_ids()));
        if let Some(id) = media_item_id {
            query = query.filter(episodes::Column::MediaItemId.eq(DbUuid(id)));
        }
        if !occupying.is_empty() {
            query = query.filter(
                episodes::Column::Id
                    .is_not_in(occupying.into_iter().map(DbUuid).collect::<Vec<_>>()),
            );
        }
        for excluded in [backed_off, given_up] {
            if !excluded.is_empty() {
                query = query.filter(
                    episodes::Column::Id
                        .is_not_in(excluded.into_iter().map(DbUuid).collect::<Vec<_>>()),
                );
            }
        }
        let (null_rank, staleness) = Self::order_nulls_first(
            backend,
            Expr::col((episodes::Entity, episodes::Column::LastLanguageCheckAt)),
        );
        let mut rows = query
            .order_by(null_rank, sea_orm::Order::Desc)
            .order_by(staleness, sea_orm::Order::Asc)
            .order_by_asc(episodes::Column::Id)
            .limit(Self::limit_page(limit))
            .all(self.db.conn())
            .await?;

        if let Some(hook) = &self.upgrade_downloads {
            let keys: Vec<EpisodeSeasonKey> = rows
                .iter()
                .map(|episode| EpisodeSeasonKey {
                    episode_id: episode.id.0,
                    media_item_id: episode.media_item_id.0,
                    season_number: episode.season_number,
                })
                .collect();
            let covered = hook
                .episodes_in_active_season_packs(&keys)
                .await
                .map_err(Self::upgrade_error)?;
            rows.retain(|episode| !covered.contains(&episode.id.0));
        }

        let episode_ids: Vec<Uuid> = rows.iter().map(|row| row.id.0).collect();
        let files = self.analyzed_files_by_episodes(&episode_ids).await?;
        let show_ids: Vec<Uuid> = rows
            .iter()
            .map(|episode| episode.media_item_id.0)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let shows = self.items_by_ids(&show_ids).await?;
        let mut profiles: HashMap<Uuid, Option<QualityProfileView>> = HashMap::new();
        for show in shows.values() {
            let resolved = self.resolve_profile_for_row(show).await?;
            profiles.insert(show.id.0, resolved);
        }
        let mut candidates = Vec::new();
        let mut clean_ids = Vec::new();
        for episode in rows {
            let Some(show) = shows.get(&episode.media_item_id.0) else {
                clean_ids.push(episode.id.0);
                continue;
            };
            let Some(profile) = profiles.get(&episode.media_item_id.0).cloned().flatten() else {
                clean_ids.push(episode.id.0);
                continue;
            };
            let episode_files = files.get(&episode.id.0).map_or(&[][..], Vec::as_slice);
            match self.language_gap(show, episode_files, &profile, MediaType::Episode) {
                Some((file, score)) => candidates.push(UpgradeCandidate {
                    media_item_id: episode.media_item_id.0,
                    episode_id: Some(episode.id.0),
                    season_number: Some(episode.season_number),
                    media_file_id: file.id.0,
                    score,
                    reasons: vec![UpgradeReason::Language],
                }),
                None => clean_ids.push(episode.id.0),
            }
        }
        self.stamp_language_checked(ReasonKind::Episode, &clean_ids)
            .await?;
        Ok(candidates)
    }

    /// `Upgrades.merge_candidates/3`: interleaves the lists, unions the
    /// reasons of a shared entry and keeps the first candidate's place.
    pub fn merge_candidates<K: Eq + std::hash::Hash + Clone>(
        quality: Vec<UpgradeCandidate>,
        language: Vec<UpgradeCandidate>,
        key: impl Fn(&UpgradeCandidate) -> K,
    ) -> Vec<UpgradeCandidate> {
        let mut quality: Vec<UpgradeCandidate> = quality
            .into_iter()
            .map(|candidate| {
                if candidate.reasons.is_empty() {
                    UpgradeCandidate {
                        reasons: vec![UpgradeReason::Quality],
                        ..candidate
                    }
                } else {
                    candidate
                }
            })
            .collect();
        let mut order: Vec<K> = Vec::new();
        let mut by_key: HashMap<K, UpgradeCandidate> = HashMap::new();
        let mut qi = quality.drain(..);
        let mut li = language.into_iter();
        loop {
            let next = match (qi.next(), li.next()) {
                (Some(first), Some(second)) => {
                    for candidate in [first, second] {
                        let k = key(&candidate);
                        if let Some(existing) = by_key.get_mut(&k) {
                            for reason in candidate.reasons {
                                if !existing.reasons.contains(&reason) {
                                    existing.reasons.push(reason);
                                }
                            }
                        } else {
                            order.push(k.clone());
                            by_key.insert(k, candidate);
                        }
                    }
                    continue;
                }
                (Some(first), None) => first,
                (None, Some(second)) => second,
                (None, None) => break,
            };
            let k = key(&next);
            if let Some(existing) = by_key.get_mut(&k) {
                for reason in next.reasons {
                    if !existing.reasons.contains(&reason) {
                        existing.reasons.push(reason);
                    }
                }
            } else {
                order.push(k.clone());
                by_key.insert(k, next);
            }
        }
        order
            .into_iter()
            .filter_map(|k| by_key.remove(&k))
            .collect()
    }

    /// `Upgrades.bucket_open?/4`: whether `reason`'s backoff bucket for
    /// `kind` lets `resource_id` be searched now (not backing off and, for
    /// language, not given up).
    pub async fn bucket_open(
        &self,
        kind: ReasonKind,
        reason: UpgradeReason,
        resource_id: Uuid,
        season_number: Option<i32>,
    ) -> Result<bool, LibraryError> {
        let name = bucket(kind, reason);
        let now = self.clock.now();
        if let Some(hook) = &self.upgrade_backoffs {
            if let Some(state) = hook
                .backoff(name, resource_id, season_number)
                .await
                .map_err(Self::upgrade_error)?
                && let Some(next) = state.next_eligible_at
                && next > now
            {
                return Ok(false);
            }
            if reason == UpgradeReason::Language
                && let Some(state) = hook
                    .backoff(name, resource_id, season_number)
                    .await
                    .map_err(Self::upgrade_error)?
                && let Some(first) = state.first_failed_at
                && now.signed_duration_since(first).num_seconds() > GIVE_UP_SECONDS
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// `Upgrades.stamp_checked/2`: stamps `last_upgrade_check_at`.
    pub async fn stamp_checked(&self, kind: ReasonKind, ids: &[Uuid]) -> Result<u64, LibraryError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let now = UtcSeconds::new(self.clock.now());
        let keys: Vec<DbUuid> = ids.iter().copied().map(DbUuid).collect();
        let result = match kind {
            ReasonKind::Movie => {
                media_items::Entity::update_many()
                    .col_expr(
                        media_items::Column::LastUpgradeCheckAt,
                        Expr::value(Some(now)),
                    )
                    .filter(media_items::Column::Id.is_in(keys))
                    .exec(self.db.conn())
                    .await?
            }
            ReasonKind::Episode => {
                episodes::Entity::update_many()
                    .col_expr(episodes::Column::LastUpgradeCheckAt, Expr::value(Some(now)))
                    .filter(episodes::Column::Id.is_in(keys))
                    .exec(self.db.conn())
                    .await?
            }
            ReasonKind::Season => return Err(LibraryError::Invalid("season stamp".to_owned())),
        };
        Ok(result.rows_affected)
    }

    /// `Upgrades.stamp_language_checked/2`: stamps
    /// `last_language_check_at`.
    pub async fn stamp_language_checked(
        &self,
        kind: ReasonKind,
        ids: &[Uuid],
    ) -> Result<u64, LibraryError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let now = UtcSeconds::new(self.clock.now());
        let keys: Vec<DbUuid> = ids.iter().copied().map(DbUuid).collect();
        let result = match kind {
            ReasonKind::Movie => {
                media_items::Entity::update_many()
                    .col_expr(
                        media_items::Column::LastLanguageCheckAt,
                        Expr::value(Some(now)),
                    )
                    .filter(media_items::Column::Id.is_in(keys))
                    .exec(self.db.conn())
                    .await?
            }
            ReasonKind::Episode => {
                episodes::Entity::update_many()
                    .col_expr(
                        episodes::Column::LastLanguageCheckAt,
                        Expr::value(Some(now)),
                    )
                    .filter(episodes::Column::Id.is_in(keys))
                    .exec(self.db.conn())
                    .await?
            }
            ReasonKind::Season => return Err(LibraryError::Invalid("season stamp".to_owned())),
        };
        Ok(result.rows_affected)
    }

    async fn files_for_media_item(
        &self,
        media_item_id: Uuid,
    ) -> Result<Vec<media_files::Model>, LibraryError> {
        Ok(media_files::Entity::find()
            .filter(analyzed_condition())
            .filter(media_files::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .order_by_stored(
                self.db.backend(),
                media_files::Entity,
                media_files::Column::InsertedAt,
                media_files::Column::Id,
            )
            .all(self.db.conn())
            .await?)
    }

    async fn files_for_episode(
        &self,
        episode_id: Uuid,
    ) -> Result<Vec<media_files::Model>, LibraryError> {
        Ok(media_files::Entity::find()
            .filter(analyzed_condition())
            .filter(media_files::Column::EpisodeId.eq(DbUuid(episode_id)))
            .order_by_stored(
                self.db.backend(),
                media_files::Entity,
                media_files::Column::InsertedAt,
                media_files::Column::Id,
            )
            .all(self.db.conn())
            .await?)
    }

    /// `Upgrades.current_best_file_id/2`: the id of the current best
    /// analyzed, untrashed file for a movie or an episode, or `None` when
    /// nothing scorable resolves.
    pub async fn current_best_file_id(
        &self,
        media_item_id: Option<Uuid>,
        episode_id: Option<Uuid>,
    ) -> Result<Option<Uuid>, LibraryError> {
        match (media_item_id, episode_id) {
            (Some(id), None) => {
                let Some(item) = media_items::Entity::find_by_id(DbUuid(id))
                    .one(self.db.conn())
                    .await?
                else {
                    return Ok(None);
                };
                let Some(profile) = self.resolve_profile_for_row(&item).await? else {
                    return Ok(None);
                };
                let files = self.files_for_media_item(id).await?;
                Ok(best_file(&files, &profile, MediaType::Movie).map(|(file, _)| file.id.0))
            }
            (None, Some(episode_id)) => {
                let Some(episode) = episodes::Entity::find_by_id(DbUuid(episode_id))
                    .one(self.db.conn())
                    .await?
                else {
                    return Ok(None);
                };
                let Some(item) = media_items::Entity::find_by_id(episode.media_item_id)
                    .one(self.db.conn())
                    .await?
                else {
                    return Ok(None);
                };
                let Some(profile) = self.resolve_profile_for_row(&item).await? else {
                    return Ok(None);
                };
                let files = self.files_for_episode(episode_id).await?;
                Ok(best_file(&files, &profile, MediaType::Episode).map(|(file, _)| file.id.0))
            }
            _ => Ok(None),
        }
    }

    /// A stored media file row as an upgrade target, or `None` when gone.
    pub async fn upgrade_media_file(
        &self,
        media_file_id: Uuid,
    ) -> Result<Option<UpgradeMediaFile>, LibraryError> {
        let Some(row) = media_files::Entity::find_by_id(DbUuid(media_file_id))
            .one(self.db.conn())
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(UpgradeMediaFile {
            id: row.id.0,
            media_item_id: row.media_item_id.map(|id| id.0),
            episode_id: row.episode_id.map(|id| id.0),
            trashed: row.trashed_at.is_some(),
            input: media_file_input(&row),
        }))
    }

    /// `TVShowSearch.should_prefer_season_pack?/3`'s total episode count for
    /// a season: metadata's season `episode_count` when positive, else the
    /// DB episode count, else `None` (the caller then treats the candidate
    /// count as the total).
    pub async fn season_episode_total(
        &self,
        media_item_id: Uuid,
        season_number: i32,
    ) -> Result<Option<usize>, LibraryError> {
        if let Some(item) = media_items::Entity::find_by_id(DbUuid(media_item_id))
            .one(self.db.conn())
            .await?
            && let Some(count) = metadata_episode_count(item.metadata.as_deref(), season_number)
        {
            return Ok(Some(count));
        }
        let count = episodes::Entity::find()
            .filter(episodes::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .filter(episodes::Column::SeasonNumber.eq(season_number))
            .count(self.db.conn())
            .await?;
        if count == 0 {
            Ok(None)
        } else {
            Ok(Some(usize::try_from(count).unwrap_or(usize::MAX)))
        }
    }

    /// `Upgrades.audio_preference_changed/1`: clears the item's and its
    /// episodes' language checks and language backoff, then enqueues a
    /// language-only sweep scoped to the item. Quality stamps and quality
    /// backoff stay.
    pub async fn audio_preference_changed(&self, media_item_id: Uuid) -> Result<(), LibraryError> {
        let episode_ids: Vec<Uuid> = episodes::Entity::find()
            .select_only()
            .column(episodes::Column::Id)
            .filter(episodes::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .into_tuple::<DbUuid>()
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(|id| id.0)
            .collect();
        media_items::Entity::update_many()
            .col_expr(
                media_items::Column::LastLanguageCheckAt,
                Expr::value(None::<UtcSeconds>),
            )
            .filter(media_items::Column::Id.eq(DbUuid(media_item_id)))
            .exec(self.db.conn())
            .await?;
        episodes::Entity::update_many()
            .col_expr(
                episodes::Column::LastLanguageCheckAt,
                Expr::value(None::<UtcSeconds>),
            )
            .filter(episodes::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .exec(self.db.conn())
            .await?;
        if let Some(hook) = &self.upgrade_backoffs {
            hook.clear_language_backoffs(media_item_id, &episode_ids)
                .await
                .map_err(Self::upgrade_error)?;
        }
        self.enqueue_sweep_for_item(media_item_id).await;
        Ok(())
    }

    /// `Upgrades.audio_preference_changed/1`'s `UpgradeSweep.enqueue_for_item/1`.
    async fn enqueue_sweep_for_item(&self, media_item_id: Uuid) {
        let (Some(jobs), Some(factory)) = (&self.jobs, &self.upgrade_jobs) else {
            tracing::warn!(
                %media_item_id,
                "Failed to enqueue scoped upgrade sweep: jobs service or UpgradeJobFactory hook unavailable"
            );
            return;
        };
        let job = factory.sweep_job(json!({ "media_item_id": media_item_id }));
        if let Err(error) = jobs.insert(job).await {
            tracing::warn!(%media_item_id, %error, "Failed to enqueue scoped upgrade sweep");
        }
    }

    /// How many files are stuck mid-upgrade (`Mydia.Health.upgrade_health/0`):
    /// they still name the file they supersede an hour after their import, so
    /// `UpgradeFinalize` never ran or failed and both copies stay on disk.
    pub async fn stuck_upgrades(&self) -> Result<u64, LibraryError> {
        let cutoff = self.clock.now() - Duration::hours(1);
        Ok(media_files::Entity::find()
            .filter(media_files::Column::SupersedesMediaFileId.is_not_null())
            .filter(media_files::Column::InsertedAt.lt(UtcSeconds::new(cutoff)))
            .count(self.db.conn())
            .await?)
    }

    /// `Library.Analysis.maybe_enqueue_upgrade_finalize/1`: enqueues
    /// `Mydia.Jobs.UpgradeFinalize` when an analyzed file supersedes another.
    pub(crate) async fn maybe_enqueue_upgrade_finalize(
        &self,
        media_file_id: Uuid,
        supersedes_media_file_id: Option<Uuid>,
    ) {
        if supersedes_media_file_id.is_none() {
            return;
        }
        let (Some(jobs), Some(factory)) = (&self.jobs, &self.upgrade_jobs) else {
            tracing::warn!(
                %media_file_id,
                "Failed to enqueue UpgradeFinalize: jobs service or UpgradeJobFactory hook unavailable"
            );
            return;
        };
        let job = factory.finalize_job(json!({ "media_file_id": media_file_id }));
        if let Err(error) = jobs.insert(job).await {
            tracing::warn!(%media_file_id, %error, "Failed to enqueue UpgradeFinalize");
        }
    }

    /// `Upgrades.blacklist_redundant_upgrade/2`: called by `MediaImport` when
    /// a release imported onto the very file it targeted at the same size.
    pub async fn blacklist_redundant_upgrade(
        &self,
        download_id: Uuid,
        target_media_file_id: Uuid,
    ) -> bool {
        let Some(hook) = &self.upgrade_downloads else {
            tracing::error!(
                media_file_id = %target_media_file_id,
                download_id = %download_id,
                "Could not blacklist redundant upgrade release: UpgradeDownloads hook unavailable"
            );
            return false;
        };
        match hook
            .blacklist_redundant_upgrade(download_id, target_media_file_id)
            .await
        {
            Ok(flag) => flag,
            Err(error) => {
                tracing::error!(
                    media_file_id = %target_media_file_id,
                    download_id = %download_id,
                    %error,
                    "Failed to blacklist redundant upgrade release"
                );
                false
            }
        }
    }

    async fn clear_pointer(
        &self,
        file: &media_files::Model,
    ) -> Result<media_files::Model, LibraryError> {
        let mut active = file.clone().into_active_model();
        active.supersedes_media_file_id = Set(None);
        active.updated_at = Set(UtcSeconds::new(self.clock.now()));
        Ok(active.update(self.db.conn()).await?)
    }

    async fn superseded_file(
        &self,
        pointer: Option<DbUuid>,
    ) -> Result<Option<media_files::Model>, LibraryError> {
        let Some(id) = pointer else {
            return Ok(None);
        };
        let Some(old) = media_files::Entity::find_by_id(id)
            .one(self.db.conn())
            .await?
        else {
            return Ok(None);
        };
        if old.trashed_at.is_some() {
            Ok(None)
        } else {
            Ok(Some(old))
        }
    }

    async fn resolve_media_context(
        &self,
        file: &media_files::Model,
    ) -> Result<(Option<MediaType>, Option<media_items::Model>), LibraryError> {
        if let Some(episode_id) = file.episode_id {
            let Some(episode) = episodes::Entity::find_by_id(episode_id)
                .one(self.db.conn())
                .await?
            else {
                return Ok((Some(MediaType::Episode), None));
            };
            let item = media_items::Entity::find_by_id(episode.media_item_id)
                .one(self.db.conn())
                .await?;
            return Ok((Some(MediaType::Episode), item));
        }
        if let Some(media_item_id) = file.media_item_id {
            let item = media_items::Entity::find_by_id(media_item_id)
                .one(self.db.conn())
                .await?;
            return Ok((Some(MediaType::Movie), item));
        }
        Ok((None, None))
    }

    async fn title_languages(
        &self,
        new_file: &media_files::Model,
        policy: &AudioLanguagePolicy,
    ) -> NewFileLanguages {
        let Some(download_id) = download_id_for(new_file) else {
            return NewFileLanguages::Unknown;
        };
        let Some(hook) = &self.upgrade_downloads else {
            return NewFileLanguages::Unknown;
        };
        let info: Option<UpgradeDownloadInfo> = match hook.upgrade_download(download_id).await {
            Ok(info) => info,
            Err(error) => {
                tracing::warn!(%download_id, %error, "Could not read upgrade download for language");
                None
            }
        };
        let Some(title) = info.and_then(|info| info.title) else {
            return NewFileLanguages::Unknown;
        };
        let detected = ReleaseLanguages::detect(Some(&title), policy.original_language.as_deref());
        if detected.assumed {
            NewFileLanguages::Assumed(detected.languages)
        } else {
            NewFileLanguages::Known(FileLanguages::Known(detected.languages))
        }
    }

    async fn new_file_languages(
        &self,
        new_file: &media_files::Model,
        policy: &AudioLanguagePolicy,
    ) -> NewFileLanguages {
        let detected = detect_file_languages_row(new_file);
        match detected {
            FileLanguages::Known(_) => NewFileLanguages::Known(detected),
            FileLanguages::Unknown => self.title_languages(new_file, policy).await,
        }
    }

    fn compare_new_file_languages(
        policy: &AudioLanguagePolicy,
        old_languages: &FileLanguages,
        new_languages: &NewFileLanguages,
    ) -> LanguageComparison {
        match new_languages {
            NewFileLanguages::Assumed(languages) => {
                match compare_languages(
                    Some(policy),
                    old_languages,
                    &FileLanguages::Known(languages.clone()),
                ) {
                    LanguageComparison::Better if none_preferred(Some(policy), old_languages) => {
                        LanguageComparison::Better
                    }
                    _ => LanguageComparison::Equal,
                }
            }
            NewFileLanguages::Known(languages) => {
                compare_languages(Some(policy), old_languages, languages)
            }
            NewFileLanguages::Unknown => {
                let _ = policy;
                LanguageComparison::Equal
            }
        }
    }

    async fn language_comparison(
        &self,
        new_file: &media_files::Model,
        old_file: &media_files::Model,
        media_item: &media_items::Model,
    ) -> (LanguageComparison, Vec<String>, Vec<String>, UpgradeReason) {
        let policy = self.upgrade_policy_for_row(media_item);
        let old_languages = detect_file_languages_row(old_file);
        let new_languages = self.new_file_languages(new_file, &policy).await;
        let verdict = Self::compare_new_file_languages(&policy, &old_languages, &new_languages);
        let new_audio = match &new_languages {
            NewFileLanguages::Assumed(languages) => languages.clone(),
            NewFileLanguages::Known(languages) => languages.to_list(),
            NewFileLanguages::Unknown => Vec::new(),
        };
        let reason = if verdict == LanguageComparison::Equal {
            UpgradeReason::Quality
        } else {
            UpgradeReason::Language
        };
        (verdict, old_languages.to_list(), new_audio, reason)
    }

    async fn blacklist_release(&self, new_file: &media_files::Model) -> bool {
        let Some(download_id) = download_id_for(new_file) else {
            tracing::error!(
                media_file_id = %new_file.id.0,
                "Could not blacklist rejected upgrade release: no traceable (indexer, guid) for the originating download"
            );
            return false;
        };
        let Some(hook) = &self.upgrade_downloads else {
            tracing::error!(
                media_file_id = %new_file.id.0,
                %download_id,
                "Could not blacklist rejected upgrade release: UpgradeDownloads hook unavailable"
            );
            return false;
        };
        match hook
            .blacklist_upgrade_release(download_id, Some(new_file.id.0))
            .await
        {
            Ok(flag) => flag,
            Err(error) => {
                tracing::error!(
                    media_file_id = %new_file.id.0,
                    %download_id,
                    %error,
                    "Failed to blacklist rejected upgrade release"
                );
                false
            }
        }
    }

    fn upgrade_event_resource(
        new_file: &media_files::Model,
        media_item: &media_items::Model,
    ) -> (&'static str, Uuid) {
        match new_file.episode_id {
            Some(episode_id) => ("episode", episode_id.0),
            None => ("media_item", media_item.id.0),
        }
    }

    fn upgrade_event_metadata(
        new_file: &media_files::Model,
        old_file: &media_files::Model,
        media_item: &media_items::Model,
        comparison: &UpgradeComparison,
    ) -> Value {
        let old_breakdown = component_scores_value(&comparison.old_breakdown);
        let new_breakdown = component_scores_value(&comparison.new_breakdown);
        let delta = breakdown_delta(&comparison.old_breakdown, &comparison.new_breakdown);
        json!({
            "title": media_item.title,
            "media_type": media_item.r#type,
            "new_file_id": new_file.id.0,
            "old_file_id": old_file.id.0,
            "new_resolution": new_file.resolution,
            "old_resolution": old_file.resolution,
            "new_codec": new_file.codec,
            "old_codec": old_file.codec,
            "old_score": comparison.old_score,
            "new_score": comparison.new_score,
            "delta": comparison.delta,
            "old_breakdown": old_breakdown,
            "new_breakdown": new_breakdown,
            "breakdown_delta": delta,
            "reason": reasons::reason_str(comparison.reason),
            "old_audio_languages": comparison.old_audio_languages,
            "new_audio_languages": comparison.new_audio_languages,
        })
    }

    fn publish_file_upgraded(
        &self,
        new_file: &media_files::Model,
        old_file: &media_files::Model,
        media_item: &media_items::Model,
        comparison: &UpgradeComparison,
    ) {
        let (resource_type, resource_id) = Self::upgrade_event_resource(new_file, media_item);
        self.events.publish(ActivityRecord {
            category: "media".to_owned(),
            kind: "media_file.upgraded".to_owned(),
            actor_type: Some("job".to_owned()),
            actor_id: Some("upgrade_finalize".to_owned()),
            resource_type: Some(resource_type.to_owned()),
            resource_id: Some(resource_id),
            severity: Severity::Info,
            metadata: Self::upgrade_event_metadata(new_file, old_file, media_item, comparison),
        });
    }

    fn publish_upgrade_rejected(
        &self,
        new_file: &media_files::Model,
        old_file: &media_files::Model,
        media_item: &media_items::Model,
        comparison: &UpgradeComparison,
        blacklisted: bool,
    ) {
        let (resource_type, resource_id) = Self::upgrade_event_resource(new_file, media_item);
        let mut metadata = Self::upgrade_event_metadata(new_file, old_file, media_item, comparison);
        if let Some(map) = metadata.as_object_mut() {
            map.insert("blacklisted".to_owned(), Value::Bool(blacklisted));
        }
        self.events.publish(ActivityRecord {
            category: "media".to_owned(),
            kind: "media_file.upgrade_rejected".to_owned(),
            actor_type: Some("job".to_owned()),
            actor_id: Some("upgrade_finalize".to_owned()),
            resource_type: Some(resource_type.to_owned()),
            resource_id: Some(resource_id),
            severity: Severity::Warning,
            metadata,
        });
    }

    fn publish_finalize_job_failed(
        &self,
        new_file_id: Uuid,
        old_file_id: Uuid,
        media_item_id: Option<Uuid>,
        reason: &'static str,
    ) {
        self.events.publish(ActivityRecord {
            category: "system".to_owned(),
            kind: "job.failed".to_owned(),
            actor_type: Some("job".to_owned()),
            actor_id: Some("upgrade_finalize".to_owned()),
            resource_type: None,
            resource_id: None,
            severity: Severity::Error,
            metadata: json!({
                "job_name": "upgrade_finalize",
                "error_message": "Could not score an automatic-upgrade comparison; left both files untouched",
                "media_file_id": new_file_id,
                "superseded_media_file_id": old_file_id,
                "media_item_id": media_item_id,
                "reason": reason,
            }),
        });
    }

    async fn handle_unscorable(
        &self,
        new_file: &media_files::Model,
        old_file: &media_files::Model,
        media_item: Option<&media_items::Model>,
        reason: &'static str,
    ) -> Result<FinalizeOutcome, LibraryError> {
        tracing::error!(
            media_file_id = %new_file.id.0,
            superseded_media_file_id = %old_file.id.0,
            reason,
            "Cannot finalize upgrade: unable to score the comparison — clearing the pointer and leaving both files as ordinary imports"
        );
        self.publish_finalize_job_failed(
            new_file.id.0,
            old_file.id.0,
            media_item.map(|item| item.id.0),
            reason,
        );
        self.clear_pointer(new_file).await?;
        Ok(FinalizeOutcome::Unscorable)
    }

    async fn apply_upgrade(
        &self,
        new_file: &media_files::Model,
        old_file: &media_files::Model,
        media_item: &media_items::Model,
        comparison: &UpgradeComparison,
    ) -> Result<FinalizeOutcome, LibraryError> {
        let trashed_old = self
            .trash_media_file(old_file.id.0, Some(TrashReason::Upgraded), true)
            .await
            .map_err(trash_error)?;
        let _cleared = self.clear_pointer(new_file).await?;
        self.publish_file_upgraded(new_file, &trashed_old, media_item, comparison);
        self.notify_media_servers(None).await;
        Ok(FinalizeOutcome::Upgraded)
    }

    async fn apply_rejection(
        &self,
        new_file: &media_files::Model,
        old_file: &media_files::Model,
        media_item: &media_items::Model,
        comparison: &UpgradeComparison,
    ) -> Result<FinalizeOutcome, LibraryError> {
        let trashed_new = self
            .trash_media_file(new_file.id.0, Some(TrashReason::UpgradeRejected), true)
            .await
            .map_err(trash_error)?;
        let blacklisted = self.blacklist_release(&trashed_new).await;
        let _cleared = self.clear_pointer(&trashed_new).await?;
        self.publish_upgrade_rejected(&trashed_new, old_file, media_item, comparison, blacklisted);
        self.notify_media_servers(None).await;
        Ok(FinalizeOutcome::Rejected)
    }

    async fn finalize_scored_comparison(
        &self,
        new_file: &media_files::Model,
        old_file: &media_files::Model,
        media_item: &media_items::Model,
        media_type: MediaType,
        profile: &QualityProfileView,
    ) -> Result<FinalizeOutcome, LibraryError> {
        let comparator = profile_views_comparable(profile);
        let old_result =
            score_file_with_breakdown(&media_file_input(old_file), &comparator, media_type);
        let new_result =
            score_file_with_breakdown(&media_file_input(new_file), &comparator, media_type);
        let (old_scored, new_scored) = match (old_result, new_result) {
            (Some(old), Some(new)) => (old, new),
            (None, _) => {
                return self
                    .handle_unscorable(new_file, old_file, Some(media_item), "old_file_unscorable")
                    .await;
            }
            (_, None) => {
                return self
                    .handle_unscorable(new_file, old_file, Some(media_item), "new_file_unscorable")
                    .await;
            }
        };
        let delta = round1(new_scored.score - old_scored.score);
        let (language_verdict, old_audio_languages, new_audio_languages, reason) = self
            .language_comparison(new_file, old_file, media_item)
            .await;
        let comparison = UpgradeComparison {
            old_score: old_scored.score,
            new_score: new_scored.score,
            delta,
            old_breakdown: old_scored.breakdown,
            new_breakdown: new_scored.breakdown,
            reason,
            old_audio_languages,
            new_audio_languages,
        };
        let keep_new = match language_verdict {
            LanguageComparison::Better => true,
            LanguageComparison::Worse => false,
            LanguageComparison::Equal => {
                profile.upgrades_allowed && clears_margin(delta, &comparator)
            }
        };
        if keep_new {
            self.apply_upgrade(new_file, old_file, media_item, &comparison)
                .await
        } else {
            self.apply_rejection(new_file, old_file, media_item, &comparison)
                .await
        }
    }

    /// `Upgrades.finalize_upgrade/1`: decides whether a just-analyzed
    /// automatic-upgrade import beats the file it was grabbed to replace.
    pub async fn finalize_upgrade(
        &self,
        media_file_id: Uuid,
    ) -> Result<FinalizeOutcome, LibraryError> {
        let Some(new_file) = media_files::Entity::find_by_id(DbUuid(media_file_id))
            .one(self.db.conn())
            .await?
        else {
            return Ok(FinalizeOutcome::Noop);
        };
        if new_file.supersedes_media_file_id.is_none() {
            return Ok(FinalizeOutcome::Noop);
        }
        if new_file.trashed_at.is_some() {
            let _ = self.clear_pointer(&new_file).await?;
            return Ok(FinalizeOutcome::Noop);
        }
        let Some(old_file) = self
            .superseded_file(new_file.supersedes_media_file_id)
            .await?
        else {
            let _ = self.clear_pointer(&new_file).await?;
            return Ok(FinalizeOutcome::Orphaned);
        };
        let (media_type, media_item) = self.resolve_media_context(&new_file).await?;
        let profile = match &media_item {
            Some(item) => self.resolve_profile_for_row(item).await?,
            None => None,
        };
        let Some(profile) = profile else {
            return self
                .handle_unscorable(
                    &new_file,
                    &old_file,
                    media_item.as_ref(),
                    "no_quality_profile",
                )
                .await;
        };
        let (Some(item), Some(media_type)) = (media_item, media_type) else {
            return self
                .handle_unscorable(&new_file, &old_file, None, "no_quality_profile")
                .await;
        };
        self.finalize_scored_comparison(&new_file, &old_file, &item, media_type, &profile)
            .await
    }
}

fn trash_error(error: TrashError) -> LibraryError {
    match error {
        TrashError::Library(library) => library,
        other => LibraryError::Upgrades(other.to_string()),
    }
}

fn component_scores_value(scores: &ComponentScores) -> Value {
    serde_json::to_value(scores).unwrap_or_else(|_| Value::Object(Map::new()))
}

fn breakdown_delta(old: &ComponentScores, new: &ComponentScores) -> Value {
    let Ok(old_value) = serde_json::to_value(old) else {
        return Value::Object(Map::new());
    };
    let Ok(new_value) = serde_json::to_value(new) else {
        return Value::Object(Map::new());
    };
    let (Some(old_map), Some(new_map)) = (old_value.as_object(), new_value.as_object()) else {
        return Value::Object(Map::new());
    };
    let keys: BTreeSet<&String> = old_map.keys().chain(new_map.keys()).collect();
    let mut out = Map::new();
    for key in keys {
        let old_score = old_map.get(key).and_then(Value::as_f64).unwrap_or(0.0);
        let new_score = new_map.get(key).and_then(Value::as_f64).unwrap_or(0.0);
        out.insert(key.clone(), json!(round1(new_score - old_score)));
    }
    Value::Object(out)
}

fn metadata_episode_count(metadata: Option<&str>, season_number: i32) -> Option<usize> {
    let seasons = metadata_json(metadata)
        .get("seasons")
        .and_then(Value::as_array)
        .cloned()?;
    for season in seasons {
        if season.get("season_number").and_then(Value::as_i64) == Some(i64::from(season_number)) {
            let count = season.get("episode_count").and_then(Value::as_i64)?;
            if count > 0 {
                return usize::try_from(count).ok();
            }
            return None;
        }
    }
    None
}

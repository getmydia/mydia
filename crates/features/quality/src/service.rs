//! `QualityService` and [`QualityDirectory`]: CRUD for quality profiles,
//! custom formats, per-profile custom format scores, release scoring, and
//! default profile seeding.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use mydia_config::{Config, ConfigHandle};
use mydia_core::auth::Role;
use mydia_core::clock::Clock;
use mydia_db::types::{DbUuid, TextArray, UtcSeconds};
use mydia_db::{Backend, Db, is_foreign_key_violation};
use mydia_events::{Audience, Event, EventBus};
use mydia_http::AppState;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, DatabaseTransaction, DbErr, EntityTrait as _,
    QueryFilter as _, QueryOrder as _, Set, SqlErr, SqliteTransactionMode, TransactionOptions,
    TransactionTrait as _,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::attrs::{CanonicalAttrs, MediaFileInput, MediaType, from_quality};
use crate::comparator::{
    ComparatorProfile, UpgradeOptions, UpgradeVerdict, check_upgrade as eval_upgrade,
    is_below_cutoff as eval_below_cutoff, profile_limit_violation, score_file_with_breakdown,
};
use crate::custom_formats::{
    BUILTIN_FORMATS, CompiledFormat, CustomFormatScoreResult, PatternTestResult, SCORE_LIMIT,
    builtin_by_slug, compile_patterns, is_builtin_slug, score_title, test_patterns, unique_slug,
    validate_patterns,
};
use crate::entities::{custom_formats, quality_profile_custom_formats, quality_profiles};
use crate::error::QualityError;
use crate::languages::ReleaseLanguages;
use crate::parser::{
    ASSUMED_RESOLUTION, ParsedQuality, effective_resolution, parse_release_quality, quality_score,
};
use crate::presets::{SEEDED_DEFAULT_PROFILE_NAME, default_profiles};
use crate::settings::DEFAULT_QUALITY_PROFILE_ID;
use crate::sources;
use crate::standards::{QualityScoreResult, QualityStandards, score_media_file};

/// Published when quality profiles or their custom format scores change.
#[derive(Debug, Clone, Serialize)]
pub struct QualityProfilesChanged;

impl Event for QualityProfilesChanged {
    const TOPIC: &'static str = "quality.profiles_changed";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

/// Published when custom formats are created, updated, overridden, reset, or deleted.
#[derive(Debug, Clone, Serialize)]
pub struct CustomFormatsChanged;

impl Event for CustomFormatsChanged {
    const TOPIC: &'static str = "quality.custom_formats_changed";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

/// Optional hook implemented by `library` to report/clear `quality_profile_id`
/// references while deleting a profile in one transaction.
#[async_trait]
pub trait QualityProfileUsage: Send + Sync {
    async fn count_media_items(
        &self,
        txn: &DatabaseTransaction,
        profile_id: Uuid,
    ) -> Result<u64, String>;
    async fn clear_profile_usage(
        &self,
        txn: &DatabaseTransaction,
        profile_id: Uuid,
    ) -> Result<(), String>;
}

/// One custom format score assignment attached to a quality profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ProfileFormatScore {
    pub format_slug: String,
    pub score: i32,
    pub reject: bool,
}

/// Quality profile representation returned by [`QualityService`] and the REST API.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct QualityProfileView {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub upgrades_allowed: bool,
    pub upgrade_until_score: Option<i32>,
    pub min_upgrade_margin: i32,
    pub grab_delay_hours: i32,
    pub is_system: bool,
    pub version: i32,
    pub source_url: Option<String>,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub quality_standards: Option<QualityStandards>,
    pub custom_format_scores: Vec<ProfileFormatScore>,
    pub is_default: bool,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl QualityProfileView {
    /// Converts to the comparator's profile view.
    pub fn as_comparator(&self) -> ComparatorProfile {
        ComparatorProfile {
            upgrades_allowed: self.upgrades_allowed,
            upgrade_until_score: self.upgrade_until_score,
            min_upgrade_margin: Some(self.min_upgrade_margin),
            quality_standards: self.quality_standards.clone(),
        }
    }
}

/// Input for creating a new quality profile.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct QualityProfileInput {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub upgrades_allowed: Option<bool>,
    #[serde(default)]
    pub upgrade_until_score: Option<i32>,
    #[serde(default)]
    pub min_upgrade_margin: Option<i32>,
    #[serde(default)]
    pub grab_delay_hours: Option<i32>,
    pub quality_standards: QualityStandards,
}

/// Where a new profile came from: `version` 1 and nothing else when made here.
pub(crate) struct ProfileOrigin {
    pub version: i32,
    pub source_url: Option<String>,
    pub synced: bool,
}

impl Default for ProfileOrigin {
    fn default() -> Self {
        Self {
            version: 1,
            source_url: None,
            synced: false,
        }
    }
}

/// Partial update for an existing quality profile.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct QualityProfilePatch {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub upgrades_allowed: Option<bool>,
    /// Omitted keeps the stored cutoff; an explicit `null` clears it (Ecto's
    /// `cast` sets the field to `nil`, which the comparator and grab delay
    /// read as "no cutoff").
    #[serde(default, deserialize_with = "deserialize_double_option")]
    #[schema(value_type = Option<i32>)]
    pub upgrade_until_score: Option<Option<i32>>,
    #[serde(default)]
    pub min_upgrade_margin: Option<i32>,
    #[serde(default)]
    pub grab_delay_hours: Option<i32>,
    #[serde(default)]
    pub quality_standards: Option<QualityStandards>,
}

/// Deserializes `null` as `Some(None)` and an omitted field as `None`.
#[expect(
    clippy::option_option,
    reason = "tri-state field: omitted, null, value"
)]
fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// Resolved custom format (built-in, overridden built-in, or operator-created).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CustomFormatView {
    /// Database row id (`None` for an un-overridden built-in format).
    pub id: Option<Uuid>,
    pub slug: String,
    pub name: String,
    pub description: Option<String>,
    pub patterns: Vec<String>,
    pub builtin: bool,
    pub overridden: bool,
}

/// Input for creating an operator-defined custom format.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CustomFormatInput {
    pub name: String,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub patterns: Vec<String>,
}

/// Input for updating a custom format or overriding a built-in format.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct CustomFormatPatch {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub patterns: Option<Vec<String>>,
}

/// Request to score a release name (and optionally test raw regex patterns).
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ScoreReleaseRequest {
    pub release_name: String,
    #[serde(default)]
    pub profile_id: Option<Uuid>,
    #[serde(default)]
    pub media_type: Option<MediaType>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    #[serde(default)]
    pub episode_count: Option<u32>,
    #[serde(default)]
    pub is_season_pack: Option<bool>,
    #[serde(default)]
    pub patterns: Option<Vec<String>>,
}

/// Parsed release quality metadata plus derived `TRaSH` score and cam-tier flag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ParsedQualitySummary {
    #[serde(flatten)]
    pub parsed: ParsedQuality,
    pub effective_resolution: String,
    pub trash_score: i32,
    pub is_cam_tier: bool,
}

/// Response from scoring a release name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ScoreReleaseResponse {
    pub release_name: String,
    pub parsed: ParsedQualitySummary,
    pub canonical: CanonicalAttrs,
    pub quality_score: Option<QualityScoreResult>,
    pub custom_formats: CustomFormatScoreResult,
    pub limit_violation: Option<String>,
    pub rejected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern_results: Option<Vec<PatternTestResult>>,
}

/// Trait registered in `Services` so `library`, `library_api`, and `indexers`
/// can look up profiles and run quality scoring without depending on entities.
#[async_trait]
pub trait QualityDirectory: Send + Sync {
    async fn list_profiles(&self) -> Result<Vec<QualityProfileView>, QualityError>;
    async fn get_profile(&self, id: Uuid) -> Result<Option<QualityProfileView>, QualityError>;
    async fn get_default_profile(&self) -> Result<Option<QualityProfileView>, QualityError>;
    fn default_profile_id(&self) -> Option<Uuid>;
    async fn resolve_formats_for_profile(
        &self,
        profile_id: Uuid,
    ) -> Result<Vec<CompiledFormat>, QualityError>;
    async fn score_file(
        &self,
        profile_id: Uuid,
        file: &MediaFileInput,
        media_type: MediaType,
    ) -> Result<Option<QualityScoreResult>, QualityError>;
    async fn is_below_cutoff(
        &self,
        profile_id: Uuid,
        file: &MediaFileInput,
        media_type: MediaType,
    ) -> Result<bool, QualityError>;
    async fn check_upgrade(
        &self,
        profile_id: Uuid,
        file: &MediaFileInput,
        release_title: &str,
        size_bytes: Option<u64>,
        media_type: MediaType,
        options: &UpgradeOptions,
    ) -> Result<UpgradeVerdict, QualityError>;
}

/// Public service for the `quality` feature slice. Cheap to clone.
#[derive(Clone)]
pub struct QualityService {
    db: Db,
    config: ConfigHandle,
    events: EventBus,
    clock: Arc<dyn Clock>,
    usage: Option<Arc<dyn QualityProfileUsage>>,
}

impl QualityService {
    pub fn new(db: Db, config: ConfigHandle, events: EventBus, clock: Arc<dyn Clock>) -> Self {
        Self {
            db,
            config,
            events,
            clock,
            usage: None,
        }
    }

    pub fn from_state(state: &AppState) -> Self {
        let mut svc = Self::new(
            state.db.clone(),
            state.config.clone(),
            state.events.clone(),
            state.clock.clone(),
        );
        svc.usage = state.services.get::<dyn QualityProfileUsage>();
        svc
    }

    #[must_use]
    pub fn with_usage(mut self, usage: Arc<dyn QualityProfileUsage>) -> Self {
        self.usage = Some(usage);
        self
    }

    /// Reads `media.default_quality_profile_id` from the live config overlay.
    ///
    /// Only the stored value: no row means "unset". Boot seeds the row with
    /// the `Any` profile on a fresh install (`maybe_seed_default_quality_profile/0`).
    pub fn default_profile_id(&self) -> Option<Uuid> {
        let val = self.config.current().typed(&DEFAULT_QUALITY_PROFILE_ID)?;
        let raw = val.as_str()?.trim();
        if raw.is_empty() {
            return None;
        }
        Uuid::parse_str(raw).ok()
    }

    /// The default profile as Elixir sees it
    /// (`get_default_quality_profile_id/0`): the stored
    /// `media.default_quality_profile_id` setting, or `None` when no row
    /// exists or the operator cleared it (a stored empty value).
    pub fn effective_default_profile_id(&self) -> Option<Uuid> {
        self.default_profile_id()
    }

    /// Lists all quality profiles ordered by name ascending, with their custom format scores.
    pub async fn list_profiles(&self) -> Result<Vec<QualityProfileView>, QualityError> {
        let rows = quality_profiles::Entity::find()
            .order_by_asc(quality_profiles::Column::Name)
            .all(self.db.conn())
            .await?;
        let scores = quality_profile_custom_formats::Entity::find()
            .order_by_asc(quality_profile_custom_formats::Column::FormatSlug)
            .all(self.db.conn())
            .await?;
        let mut by_profile: HashMap<Uuid, Vec<ProfileFormatScore>> = HashMap::new();
        for s in scores {
            by_profile
                .entry(s.quality_profile_id.0)
                .or_default()
                .push(ProfileFormatScore {
                    format_slug: s.format_slug,
                    score: s.score,
                    reject: s.reject,
                });
        }
        let default_id = self.effective_default_profile_id();
        Ok(rows
            .into_iter()
            .map(|row| {
                let id = row.id.0;
                let cf = by_profile.remove(&id).unwrap_or_default();
                profile_to_view(row, cf, default_id)
            })
            .collect())
    }

    /// Fetches one quality profile by id.
    pub async fn get_profile(&self, id: Uuid) -> Result<QualityProfileView, QualityError> {
        let row = quality_profiles::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(QualityError::ProfileNotFound)?;
        let scores = self.list_assignments(id).await?;
        Ok(profile_to_view(
            row,
            scores,
            self.effective_default_profile_id(),
        ))
    }

    /// Fetches one quality profile by exact name, if it exists.
    pub async fn get_profile_by_name(
        &self,
        name: &str,
    ) -> Result<Option<QualityProfileView>, QualityError> {
        let Some(row) = quality_profiles::Entity::find()
            .filter(quality_profiles::Column::Name.eq(name))
            .one(self.db.conn())
            .await?
        else {
            return Ok(None);
        };
        let scores = self.list_assignments(row.id.0).await?;
        Ok(Some(profile_to_view(
            row,
            scores,
            self.effective_default_profile_id(),
        )))
    }

    /// The configuration as it is now.
    pub(crate) fn current_config(&self) -> Arc<Config> {
        self.config.current()
    }

    /// Creates a new quality profile.
    pub async fn create_profile(
        &self,
        input: QualityProfileInput,
    ) -> Result<QualityProfileView, QualityError> {
        self.insert_profile(input, ProfileOrigin::default()).await
    }

    /// [`Self::create_profile`], recording where an imported profile is from.
    pub(crate) async fn insert_profile(
        &self,
        input: QualityProfileInput,
        origin: ProfileOrigin,
    ) -> Result<QualityProfileView, QualityError> {
        let inserted = self
            .new_profile(input, origin)?
            .insert(self.db.conn())
            .await
            .map_err(map_profile_write_err)?;
        self.events.publish(QualityProfilesChanged);
        Ok(profile_to_view(
            inserted,
            Vec::new(),
            self.effective_default_profile_id(),
        ))
    }

    fn new_profile(
        &self,
        input: QualityProfileInput,
        origin: ProfileOrigin,
    ) -> Result<quality_profiles::ActiveModel, QualityError> {
        let name = input.name.trim().to_owned();
        if name.is_empty() {
            return Err(QualityError::invalid("name", "can't be blank"));
        }
        let upgrade_until_score = input.upgrade_until_score.or(Some(85));
        let min_upgrade_margin = input.min_upgrade_margin.unwrap_or(5);
        let grab_delay_hours = input.grab_delay_hours.unwrap_or(0);
        validate_profile_numbers(upgrade_until_score, min_upgrade_margin, grab_delay_hours)?;

        let mut standards = input.quality_standards;
        standards.fold_legacy_sources();
        standards.validate()?;
        let standards_json = serde_json::to_string(&standards)
            .map_err(|e| QualityError::invalid("quality_standards", e.to_string()))?;

        let now = UtcSeconds::new(self.clock.now());
        let id = Uuid::new_v4();
        let description = normalize_optional_text(input.description);

        Ok(quality_profiles::ActiveModel {
            id: Set(DbUuid(id)),
            name: Set(name),
            upgrades_allowed: Set(Some(input.upgrades_allowed.unwrap_or(true))),
            inserted_at: Set(now),
            updated_at: Set(now),
            description: Set(description),
            is_system: Set(Some(false)),
            version: Set(Some(origin.version)),
            source_url: Set(origin.source_url),
            last_synced_at: Set(origin.synced.then_some(now)),
            quality_standards: Set(Some(standards_json)),
            upgrade_until_score: Set(upgrade_until_score),
            min_upgrade_margin: Set(Some(min_upgrade_margin)),
            grab_delay_hours: Set(grab_delay_hours),
        })
    }

    /// Updates an existing quality profile.
    pub async fn update_profile(
        &self,
        id: Uuid,
        patch: QualityProfilePatch,
    ) -> Result<QualityProfileView, QualityError> {
        let existing = quality_profiles::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(QualityError::ProfileNotFound)?;
        let updated = self
            .patched_profile(existing, patch)?
            .update(self.db.conn())
            .await
            .map_err(map_profile_write_err)?;
        let scores = self.list_assignments(id).await?;
        self.events.publish(QualityProfilesChanged);
        Ok(profile_to_view(
            updated,
            scores,
            self.effective_default_profile_id(),
        ))
    }

    fn patched_profile(
        &self,
        existing: quality_profiles::Model,
        patch: QualityProfilePatch,
    ) -> Result<quality_profiles::ActiveModel, QualityError> {
        let name = match patch.name {
            Some(n) => {
                let trimmed = n.trim().to_owned();
                if trimmed.is_empty() {
                    return Err(QualityError::invalid("name", "can't be blank"));
                }
                trimmed
            }
            None => existing.name.clone(),
        };

        let upgrade_until_score = patch
            .upgrade_until_score
            .unwrap_or(existing.upgrade_until_score);
        let min_upgrade_margin = patch
            .min_upgrade_margin
            .unwrap_or_else(|| existing.min_upgrade_margin.unwrap_or(5));
        let grab_delay_hours = patch.grab_delay_hours.unwrap_or(existing.grab_delay_hours);
        validate_profile_numbers(upgrade_until_score, min_upgrade_margin, grab_delay_hours)?;

        let standards_json = match patch.quality_standards {
            Some(mut standards) => {
                standards.fold_legacy_sources();
                standards.validate()?;
                Some(
                    serde_json::to_string(&standards)
                        .map_err(|e| QualityError::invalid("quality_standards", e.to_string()))?,
                )
            }
            None => existing.quality_standards.clone(),
        };

        let description = match patch.description {
            Some(d) => normalize_optional_text(Some(d)),
            None => existing.description.clone(),
        };

        let upgrades_allowed = patch
            .upgrades_allowed
            .or(existing.upgrades_allowed)
            .unwrap_or(true);

        let now = UtcSeconds::new(self.clock.now());
        let mut active: quality_profiles::ActiveModel = existing.into();
        active.name = Set(name);
        active.description = Set(description);
        active.upgrades_allowed = Set(Some(upgrades_allowed));
        active.upgrade_until_score = Set(upgrade_until_score);
        active.min_upgrade_margin = Set(Some(min_upgrade_margin));
        active.grab_delay_hours = Set(grab_delay_hours);
        active.quality_standards = Set(standards_json);
        active.updated_at = Set(now);
        Ok(active)
    }

    /// Starts a transaction that writes, as `Db::write_txn` does.
    pub(crate) async fn begin_write(&self) -> Result<DatabaseTransaction, QualityError> {
        let options = TransactionOptions {
            sqlite_transaction_mode: (self.db.backend() == Backend::Sqlite)
                .then_some(SqliteTransactionMode::Immediate),
            ..TransactionOptions::default()
        };
        Ok(self.db.conn().begin_with_options(options).await?)
    }

    /// Writes a profile with its format scores on `txn`: the one with `id`,
    /// which keeps its name, or a new one. Once it is committed, the caller
    /// announces it with [`Self::announce_change`].
    pub(crate) async fn write_profile(
        &self,
        txn: &DatabaseTransaction,
        id: Option<Uuid>,
        input: QualityProfileInput,
        scores: Vec<ProfileFormatScore>,
    ) -> Result<Uuid, QualityError> {
        let scores = meaningful_scores(scores)?;
        let written = if let Some(id) = id {
            let existing = quality_profiles::Entity::find_by_id(DbUuid(id))
                .one(txn)
                .await?
                .ok_or(QualityError::ProfileNotFound)?;
            let patch = QualityProfilePatch {
                name: None,
                description: input.description,
                upgrades_allowed: input.upgrades_allowed,
                upgrade_until_score: Some(input.upgrade_until_score),
                min_upgrade_margin: input.min_upgrade_margin,
                grab_delay_hours: input.grab_delay_hours,
                quality_standards: Some(input.quality_standards),
            };
            self.patched_profile(existing, patch)?.update(txn).await
        } else {
            self.new_profile(input, ProfileOrigin::default())?
                .insert(txn)
                .await
        };
        let id = written.map_err(map_profile_write_err)?.id.0;
        write_scores(txn, id, scores, UtcSeconds::new(self.clock.now())).await?;
        Ok(id)
    }

    pub(crate) fn announce_change(&self) {
        self.events.publish(QualityProfilesChanged);
    }

    /// Deletes a quality profile. Refuses with [`QualityError::ProfileInUse`] if
    /// assigned to media items unless `force` is `true` (which unassigns it via
    /// the [`QualityProfileUsage`] hook in the same transaction).
    pub async fn delete_profile(&self, id: Uuid, force: bool) -> Result<(), QualityError> {
        let txn = self.begin_write().await?;
        let result: Result<(), QualityError> = async {
            let existing = quality_profiles::Entity::find_by_id(DbUuid(id))
                .one(&txn)
                .await?
                .ok_or(QualityError::ProfileNotFound)?;

            if let Some(usage) = &self.usage {
                let count = usage
                    .count_media_items(&txn, id)
                    .await
                    .map_err(QualityError::UsageHook)?;
                if count > 0 {
                    if !force {
                        return Err(QualityError::ProfileInUse { count });
                    }
                    usage
                        .clear_profile_usage(&txn, id)
                        .await
                        .map_err(QualityError::UsageHook)?;
                }
            }

            match quality_profiles::Entity::delete_by_id(existing.id)
                .exec(&txn)
                .await
            {
                Ok(_) => Ok(()),
                Err(err) if is_foreign_key_violation(&err) => {
                    Err(QualityError::ProfileInUse { count: 1 })
                }
                Err(err) => Err(err.into()),
            }
        }
        .await;

        match result {
            Ok(()) => {
                txn.commit().await?;
                self.events.publish(QualityProfilesChanged);
                Ok(())
            }
            Err(err) => {
                let _ = txn.rollback().await;
                Err(err)
            }
        }
    }

    /// Seeds the 8 default quality profiles idempotently (`ensure_default_quality_profiles/0`).
    /// Returns the number of newly created profiles.
    pub async fn ensure_default_profiles(&self) -> Result<usize, QualityError> {
        let existing: HashSet<String> = quality_profiles::Entity::find()
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(|p| p.name)
            .collect();

        let mut created = 0;
        let now = UtcSeconds::new(self.clock.now());
        for spec in default_profiles() {
            if existing.contains(spec.name) {
                continue;
            }
            let json = serde_json::to_string(&spec.quality_standards)
                .map_err(|e| QualityError::invalid("quality_standards", e.to_string()))?;
            let model = quality_profiles::ActiveModel {
                id: Set(DbUuid(Uuid::new_v4())),
                name: Set(spec.name.to_owned()),
                upgrades_allowed: Set(Some(spec.upgrades_allowed)),
                inserted_at: Set(now),
                updated_at: Set(now),
                description: Set(Some(spec.description.to_owned())),
                is_system: Set(Some(false)),
                version: Set(Some(1)),
                source_url: Set(None),
                last_synced_at: Set(None),
                quality_standards: Set(Some(json)),
                upgrade_until_score: Set(Some(spec.upgrade_until_score)),
                min_upgrade_margin: Set(Some(5)),
                grab_delay_hours: Set(0),
            };
            match model.insert(self.db.conn()).await {
                Ok(_) => created += 1,
                Err(err) if matches!(err.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))) => {
                }
                Err(err) => return Err(err.into()),
            }
        }
        Ok(created)
    }

    /// The seeded "Any" profile's id (`maybe_seed_default_quality_profile/0`'s
    /// lookup of `@seeded_default_profile_name`).
    pub async fn seeded_default_profile_id(&self) -> Result<Option<Uuid>, QualityError> {
        let row = quality_profiles::Entity::find()
            .filter(quality_profiles::Column::Name.eq(SEEDED_DEFAULT_PROFILE_NAME))
            .one(self.db.conn())
            .await?;
        Ok(row.map(|profile| profile.id.0))
    }

    /// Lists every known custom format: built-ins in manifest order (merged with
    /// any DB override), followed by operator-created formats sorted by name.
    pub async fn list_custom_formats(&self) -> Result<Vec<CustomFormatView>, QualityError> {
        let rows = custom_formats::Entity::find().all(self.db.conn()).await?;
        let mut by_slug: HashMap<String, custom_formats::Model> =
            rows.into_iter().map(|r| (r.slug.clone(), r)).collect();

        let mut out = Vec::with_capacity(BUILTIN_FORMATS.len() + by_slug.len());
        for entry in BUILTIN_FORMATS {
            if let Some(row) = by_slug.remove(entry.slug) {
                out.push(CustomFormatView {
                    id: Some(row.id.0),
                    slug: row.slug,
                    name: row.name,
                    description: row.description,
                    patterns: row.patterns.into_items(),
                    builtin: true,
                    overridden: true,
                });
            } else {
                out.push(CustomFormatView {
                    id: None,
                    slug: entry.slug.to_owned(),
                    name: entry.name.to_owned(),
                    description: Some(entry.description.to_owned()),
                    patterns: entry.patterns.iter().map(|p| (*p).to_owned()).collect(),
                    builtin: true,
                    overridden: false,
                });
            }
        }

        let mut user: Vec<custom_formats::Model> = by_slug.into_values().collect();
        user.sort_by(|a, b| a.name.cmp(&b.name));
        for row in user {
            out.push(CustomFormatView {
                id: Some(row.id.0),
                slug: row.slug,
                name: row.name,
                description: row.description,
                patterns: row.patterns.into_items(),
                builtin: false,
                overridden: false,
            });
        }

        Ok(out)
    }

    /// Fetches one custom format by UUID or slug.
    pub async fn get_custom_format(
        &self,
        id_or_slug: &str,
    ) -> Result<CustomFormatView, QualityError> {
        let all = self.list_custom_formats().await?;
        if let Ok(uuid) = Uuid::parse_str(id_or_slug) {
            return all
                .into_iter()
                .find(|f| f.id == Some(uuid))
                .ok_or(QualityError::FormatNotFound);
        }
        all.into_iter()
            .find(|f| f.slug == id_or_slug)
            .ok_or(QualityError::FormatNotFound)
    }

    /// Creates an operator-defined custom format. Rejects a slug reserved by a built-in.
    pub async fn create_custom_format(
        &self,
        input: CustomFormatInput,
    ) -> Result<CustomFormatView, QualityError> {
        let name = input.name.trim().to_owned();
        if name.is_empty() {
            return Err(QualityError::invalid("name", "can't be blank"));
        }
        let patterns = clean_patterns(input.patterns);
        validate_patterns(&patterns)?;

        let existing_slugs: HashSet<String> = custom_formats::Entity::find()
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(|r| r.slug)
            .chain(BUILTIN_FORMATS.iter().map(|b| b.slug.to_owned()))
            .collect();

        let slug = match input
            .slug
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        {
            Some(explicit) => {
                if is_builtin_slug(&explicit) {
                    return Err(QualityError::invalid(
                        "slug",
                        "is reserved by a built-in format",
                    ));
                }
                if existing_slugs.contains(&explicit) {
                    return Err(QualityError::invalid("slug", "has already been taken"));
                }
                explicit
            }
            None => unique_slug(&name, &existing_slugs),
        };

        let now = UtcSeconds::new(self.clock.now());
        let id = Uuid::new_v4();
        let model = custom_formats::ActiveModel {
            id: Set(DbUuid(id)),
            slug: Set(slug),
            name: Set(name),
            description: Set(normalize_optional_text(input.description)),
            patterns: Set(TextArray::new(patterns)),
            overrides_builtin: Set(false),
            inserted_at: Set(now),
            updated_at: Set(now),
        };

        let inserted = model
            .insert(self.db.conn())
            .await
            .map_err(map_format_write_err)?;
        self.events.publish(CustomFormatsChanged);
        Ok(CustomFormatView {
            id: Some(inserted.id.0),
            slug: inserted.slug,
            name: inserted.name,
            description: inserted.description,
            patterns: inserted.patterns.into_items(),
            builtin: false,
            overridden: false,
        })
    }

    /// Updates an operator-defined format or creates/updates an override for a
    /// built-in format (accepting either UUID or slug).
    pub async fn update_custom_format(
        &self,
        id_or_slug: &str,
        patch: CustomFormatPatch,
    ) -> Result<CustomFormatView, QualityError> {
        let existing_row = self.find_custom_format_row(id_or_slug).await?;
        let slug = existing_row
            .as_ref()
            .map_or(id_or_slug, |r| r.slug.as_str())
            .to_owned();

        if let Some(entry) = builtin_by_slug(&slug) {
            return self.override_builtin_row(entry, existing_row, patch).await;
        }

        let row = existing_row.ok_or(QualityError::FormatNotFound)?;
        let name = match patch.name {
            Some(n) => {
                let trimmed = n.trim().to_owned();
                if trimmed.is_empty() {
                    return Err(QualityError::invalid("name", "can't be blank"));
                }
                trimmed
            }
            None => row.name.clone(),
        };
        let description = match patch.description {
            Some(d) => normalize_optional_text(Some(d)),
            None => row.description.clone(),
        };
        let patterns = match patch.patterns {
            Some(p) => {
                let cleaned = clean_patterns(p);
                validate_patterns(&cleaned)?;
                cleaned
            }
            None => row.patterns.items().to_vec(),
        };

        let now = UtcSeconds::new(self.clock.now());
        let mut active: custom_formats::ActiveModel = row.into();
        active.name = Set(name);
        active.description = Set(description);
        active.patterns = Set(TextArray::new(patterns));
        active.updated_at = Set(now);
        let updated = active
            .update(self.db.conn())
            .await
            .map_err(map_format_write_err)?;

        self.events.publish(CustomFormatsChanged);
        Ok(CustomFormatView {
            id: Some(updated.id.0),
            slug: updated.slug,
            name: updated.name,
            description: updated.description,
            patterns: updated.patterns.into_items(),
            builtin: false,
            overridden: false,
        })
    }

    async fn find_custom_format_row(
        &self,
        id_or_slug: &str,
    ) -> Result<Option<custom_formats::Model>, QualityError> {
        if let Ok(uuid) = Uuid::parse_str(id_or_slug) {
            let row = custom_formats::Entity::find_by_id(DbUuid(uuid))
                .one(self.db.conn())
                .await?
                .ok_or(QualityError::FormatNotFound)?;
            Ok(Some(row))
        } else {
            Ok(custom_formats::Entity::find()
                .filter(custom_formats::Column::Slug.eq(id_or_slug))
                .one(self.db.conn())
                .await?)
        }
    }

    async fn override_builtin_row(
        &self,
        entry: &crate::custom_formats::BuiltinFormat,
        existing_row: Option<custom_formats::Model>,
        patch: CustomFormatPatch,
    ) -> Result<CustomFormatView, QualityError> {
        let description = match patch.description {
            Some(d) => normalize_optional_text(Some(d)),
            None => existing_row.as_ref().map_or_else(
                || Some(entry.description.to_owned()),
                |r| r.description.clone(),
            ),
        };
        let patterns = match patch.patterns {
            Some(p) => clean_patterns(p),
            None => existing_row.as_ref().map_or_else(
                || entry.patterns.iter().map(|p| (*p).to_owned()).collect(),
                |r| r.patterns.items().to_vec(),
            ),
        };
        validate_patterns(&patterns)?;

        let now = UtcSeconds::new(self.clock.now());
        let saved = if let Some(row) = existing_row {
            let mut active: custom_formats::ActiveModel = row.into();
            active.name = Set(entry.name.to_owned());
            active.description = Set(description);
            active.patterns = Set(TextArray::new(patterns));
            active.overrides_builtin = Set(true);
            active.updated_at = Set(now);
            active.update(self.db.conn()).await?
        } else {
            let model = custom_formats::ActiveModel {
                id: Set(DbUuid(Uuid::new_v4())),
                slug: Set(entry.slug.to_owned()),
                name: Set(entry.name.to_owned()),
                description: Set(description),
                patterns: Set(TextArray::new(patterns)),
                overrides_builtin: Set(true),
                inserted_at: Set(now),
                updated_at: Set(now),
            };
            model.insert(self.db.conn()).await?
        };

        self.events.publish(CustomFormatsChanged);
        Ok(CustomFormatView {
            id: Some(saved.id.0),
            slug: saved.slug,
            name: saved.name,
            description: saved.description,
            patterns: saved.patterns.into_items(),
            builtin: true,
            overridden: true,
        })
    }

    /// Deletes an operator-defined format (and its profile assignments), or
    /// resets an overridden built-in format back to the shipped definition.
    /// Returns [`QualityError::BuiltinCannotDelete`] for an un-overridden built-in.
    pub async fn delete_custom_format(&self, id_or_slug: &str) -> Result<(), QualityError> {
        let existing_row = self.find_custom_format_row(id_or_slug).await?;

        let slug = existing_row
            .as_ref()
            .map_or(id_or_slug, |r| r.slug.as_str())
            .to_owned();

        if is_builtin_slug(&slug) {
            let Some(row) = existing_row else {
                return Err(QualityError::BuiltinCannotDelete);
            };
            custom_formats::Entity::delete_by_id(row.id)
                .exec(self.db.conn())
                .await?;
            self.events.publish(CustomFormatsChanged);
            return Ok(());
        }

        let row = existing_row.ok_or(QualityError::FormatNotFound)?;
        let slug_for_txn = row.slug.clone();
        let row_id = row.id;
        self.db
            .write_txn(move |txn| {
                Box::pin(async move {
                    quality_profile_custom_formats::Entity::delete_many()
                        .filter(quality_profile_custom_formats::Column::FormatSlug.eq(slug_for_txn))
                        .exec(txn)
                        .await?;
                    custom_formats::Entity::delete_by_id(row_id)
                        .exec(txn)
                        .await?;
                    Ok(())
                })
            })
            .await?;
        self.events.publish(CustomFormatsChanged);
        Ok(())
    }

    /// Lists all custom format score assignments for a profile.
    pub async fn list_assignments(
        &self,
        profile_id: Uuid,
    ) -> Result<Vec<ProfileFormatScore>, QualityError> {
        let rows = quality_profile_custom_formats::Entity::find()
            .filter(quality_profile_custom_formats::Column::QualityProfileId.eq(DbUuid(profile_id)))
            .order_by_asc(quality_profile_custom_formats::Column::FormatSlug)
            .all(self.db.conn())
            .await?;
        Ok(rows
            .into_iter()
            .map(|r| ProfileFormatScore {
                format_slug: r.format_slug,
                score: r.score,
                reject: r.reject,
            })
            .collect())
    }

    /// Replaces a profile's custom format score assignments wholesale
    /// (`CustomFormats.set_assignments/2`). Entries with `score == 0 && !reject`
    /// are omitted from storage.
    pub async fn set_profile_scores(
        &self,
        profile_id: Uuid,
        entries: Vec<ProfileFormatScore>,
    ) -> Result<QualityProfileView, QualityError> {
        let profile = quality_profiles::Entity::find_by_id(DbUuid(profile_id))
            .one(self.db.conn())
            .await?
            .ok_or(QualityError::ProfileNotFound)?;

        let meaningful = meaningful_scores(entries)?;
        let now = UtcSeconds::new(self.clock.now());
        let to_insert = meaningful.clone();
        self.db
            .write_txn(move |txn| {
                Box::pin(async move {
                    write_scores(txn, profile_id, to_insert, now).await?;
                    Ok(())
                })
            })
            .await?;

        self.events.publish(QualityProfilesChanged);
        Ok(profile_to_view(
            profile,
            meaningful,
            self.effective_default_profile_id(),
        ))
    }

    /// Resolves and compiles a profile's meaningful custom format assignments
    /// (`CustomFormats.resolve_for_profile/1`).
    pub async fn resolve_formats_for_profile(
        &self,
        profile_id: Uuid,
    ) -> Result<Vec<CompiledFormat>, QualityError> {
        let assignments = self.list_assignments(profile_id).await?;
        if assignments.is_empty() {
            return Ok(Vec::new());
        }
        let all = self.list_custom_formats().await?;
        let by_slug: HashMap<String, CustomFormatView> =
            all.into_iter().map(|f| (f.slug.clone(), f)).collect();

        let mut compiled = Vec::new();
        for assignment in assignments.into_iter().filter(|a| a.reject || a.score != 0) {
            let Some(fmt) = by_slug.get(&assignment.format_slug) else {
                tracing::warn!(
                    slug = %assignment.format_slug,
                    "[CustomFormats] profile references unknown format; skipping"
                );
                continue;
            };
            match compile_patterns(&fmt.patterns) {
                Ok(patterns) => compiled.push(CompiledFormat {
                    slug: fmt.slug.clone(),
                    name: fmt.name.clone(),
                    score: assignment.score,
                    reject: assignment.reject,
                    patterns,
                }),
                Err(message) => {
                    tracing::warn!(
                        slug = %fmt.slug,
                        %message,
                        "[CustomFormats] format has an uncompilable pattern; skipping"
                    );
                }
            }
        }
        Ok(compiled)
    }

    /// Parses and scores a release name against an optional quality profile
    /// (and optionally tests raw regex patterns).
    pub async fn score_release(
        &self,
        req: ScoreReleaseRequest,
    ) -> Result<ScoreReleaseResponse, QualityError> {
        let release_name = req.release_name.trim().to_owned();
        if release_name.is_empty() {
            return Err(QualityError::invalid("release_name", "can't be blank"));
        }
        let media_type = req.media_type.unwrap_or(MediaType::Movie);
        let parsed = parse_release_quality(&release_name);
        let eff_res = effective_resolution(Some(&parsed)).to_owned();
        let trash_score = quality_score(&parsed);
        let is_cam_tier = sources::is_cam_tier(parsed.source.as_deref());

        let mut canonical = from_quality(&parsed, req.size_bytes, media_type);
        if canonical.resolution.is_none() {
            canonical.resolution = Some(ASSUMED_RESOLUTION.to_owned());
        }

        let (quality_score_res, custom_formats_res, limit_violation) =
            if let Some(profile_id) = req.profile_id {
                let profile = self.get_profile(profile_id).await?;
                let q_res = score_media_file(profile.quality_standards.as_ref(), &canonical);
                let compiled = self.resolve_formats_for_profile(profile_id).await?;
                let cf_res = score_title(&release_name, &compiled);
                let limit = profile.quality_standards.as_ref().and_then(|standards| {
                    profile_limit_violation(
                        Some(&parsed),
                        req.size_bytes,
                        req.episode_count,
                        req.is_season_pack.unwrap_or(false),
                        standards,
                        media_type,
                    )
                });
                (Some(q_res), cf_res, limit)
            } else {
                let all = self.list_custom_formats().await?;
                let mut compiled = Vec::with_capacity(all.len());
                for f in all {
                    if let Ok(patterns) = compile_patterns(&f.patterns) {
                        compiled.push(CompiledFormat {
                            slug: f.slug,
                            name: f.name,
                            score: 0,
                            reject: false,
                            patterns,
                        });
                    }
                }
                let cf_res = score_title(&release_name, &compiled);
                (None, cf_res, None)
            };

        let rejected = limit_violation.is_some() || custom_formats_res.reject;
        let pattern_results = req.patterns.map(|pats| test_patterns(&pats, &release_name));

        Ok(ScoreReleaseResponse {
            release_name,
            parsed: ParsedQualitySummary {
                parsed,
                effective_resolution: eff_res,
                trash_score,
                is_cam_tier,
            },
            canonical,
            quality_score: quality_score_res,
            custom_formats: custom_formats_res,
            limit_violation,
            rejected,
            pattern_results,
        })
    }
}

#[async_trait]
impl QualityDirectory for QualityService {
    async fn list_profiles(&self) -> Result<Vec<QualityProfileView>, QualityError> {
        Self::list_profiles(self).await
    }

    async fn get_profile(&self, id: Uuid) -> Result<Option<QualityProfileView>, QualityError> {
        match Self::get_profile(self, id).await {
            Ok(p) => Ok(Some(p)),
            Err(QualityError::ProfileNotFound) => Ok(None),
            Err(err) => Err(err),
        }
    }

    async fn get_default_profile(&self) -> Result<Option<QualityProfileView>, QualityError> {
        let Some(id) = self.effective_default_profile_id() else {
            return Ok(None);
        };
        match Self::get_profile(self, id).await {
            Ok(p) => Ok(Some(p)),
            Err(QualityError::ProfileNotFound) => Ok(None),
            Err(err) => Err(err),
        }
    }

    fn default_profile_id(&self) -> Option<Uuid> {
        Self::default_profile_id(self)
    }

    async fn resolve_formats_for_profile(
        &self,
        profile_id: Uuid,
    ) -> Result<Vec<CompiledFormat>, QualityError> {
        Self::resolve_formats_for_profile(self, profile_id).await
    }

    async fn score_file(
        &self,
        profile_id: Uuid,
        file: &MediaFileInput,
        media_type: MediaType,
    ) -> Result<Option<QualityScoreResult>, QualityError> {
        let profile = Self::get_profile(self, profile_id).await?;
        Ok(score_file_with_breakdown(
            file,
            &profile.as_comparator(),
            media_type,
        ))
    }

    async fn is_below_cutoff(
        &self,
        profile_id: Uuid,
        file: &MediaFileInput,
        media_type: MediaType,
    ) -> Result<bool, QualityError> {
        let profile = Self::get_profile(self, profile_id).await?;
        Ok(eval_below_cutoff(
            file,
            &profile.as_comparator(),
            media_type,
        ))
    }

    async fn check_upgrade(
        &self,
        profile_id: Uuid,
        file: &MediaFileInput,
        release_title: &str,
        size_bytes: Option<u64>,
        media_type: MediaType,
        options: &UpgradeOptions,
    ) -> Result<UpgradeVerdict, QualityError> {
        let profile = Self::get_profile(self, profile_id).await?;
        let candidate = parse_release_quality(release_title);
        let mut options = options.clone();
        // `Upgrades.evaluate/5` detects each release's languages from its
        // title against the policy's original language when a policy is set.
        if options.candidate_languages.is_none()
            && let Some(policy) = &options.audio_policy
        {
            options.candidate_languages = Some(ReleaseLanguages::detect(
                Some(release_title),
                policy.original_language.as_deref(),
            ));
        }
        Ok(eval_upgrade(
            file,
            &candidate,
            size_bytes,
            &profile.as_comparator(),
            media_type,
            &options,
        ))
    }
}

fn validate_profile_numbers(
    upgrade_until_score: Option<i32>,
    min_upgrade_margin: i32,
    grab_delay_hours: i32,
) -> Result<(), QualityError> {
    if upgrade_until_score.is_some_and(|score| !(0..=100).contains(&score)) {
        return Err(QualityError::invalid(
            "upgrade_until_score",
            "must be between 0 and 100",
        ));
    }
    if !(0..=100).contains(&min_upgrade_margin) {
        return Err(QualityError::invalid(
            "min_upgrade_margin",
            "must be between 0 and 100",
        ));
    }
    if !(0..=168).contains(&grab_delay_hours) {
        return Err(QualityError::invalid(
            "grab_delay_hours",
            "must be between 0 and 168",
        ));
    }
    Ok(())
}

fn normalize_optional_text(text: Option<String>) -> Option<String> {
    text.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn clean_patterns(patterns: Vec<String>) -> Vec<String> {
    patterns
        .into_iter()
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty())
        .collect()
}

fn profile_to_view(
    row: quality_profiles::Model,
    custom_format_scores: Vec<ProfileFormatScore>,
    default_id: Option<Uuid>,
) -> QualityProfileView {
    let quality_standards = row.quality_standards.as_deref().and_then(|raw| {
        serde_json::from_str::<QualityStandards>(raw)
            .map(|mut s| {
                s.fold_legacy_sources();
                s
            })
            .ok()
    });
    let id = row.id.0;
    QualityProfileView {
        id,
        name: row.name,
        description: row.description,
        upgrades_allowed: row.upgrades_allowed.unwrap_or(true),
        upgrade_until_score: row.upgrade_until_score,
        min_upgrade_margin: row.min_upgrade_margin.unwrap_or(5),
        grab_delay_hours: row.grab_delay_hours,
        is_system: row.is_system.unwrap_or(false),
        version: row.version.unwrap_or(1),
        source_url: row.source_url,
        last_synced_at: row.last_synced_at.map(UtcSeconds::get),
        quality_standards,
        custom_format_scores,
        is_default: default_id == Some(id),
        inserted_at: row.inserted_at.get(),
        updated_at: row.updated_at.get(),
    }
}

fn map_profile_write_err(err: DbErr) -> QualityError {
    if matches!(err.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))) {
        QualityError::invalid("name", "has already been taken")
    } else {
        err.into()
    }
}

fn map_format_write_err(err: DbErr) -> QualityError {
    if matches!(err.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))) {
        QualityError::invalid("slug", "has already been taken")
    } else {
        err.into()
    }
}

/// The scores worth storing: a format without a score or a reject says nothing.
fn meaningful_scores(
    entries: Vec<ProfileFormatScore>,
) -> Result<Vec<ProfileFormatScore>, QualityError> {
    let mut seen = HashSet::new();
    let mut meaningful = Vec::new();
    for mut entry in entries {
        let trimmed = entry.format_slug.trim().to_owned();
        entry.format_slug = trimmed;
        if entry.format_slug.is_empty() {
            return Err(QualityError::invalid("format_slug", "can't be blank"));
        }
        if !seen.insert(entry.format_slug.clone()) {
            return Err(QualityError::invalid(
                "format_slug",
                format!("duplicate format_slug `{}`", entry.format_slug),
            ));
        }
        if !(-SCORE_LIMIT..=SCORE_LIMIT).contains(&entry.score) {
            return Err(QualityError::invalid(
                "score",
                format!("must be between -{SCORE_LIMIT} and {SCORE_LIMIT}"),
            ));
        }
        if entry.reject || entry.score != 0 {
            meaningful.push(entry);
        }
    }
    Ok(meaningful)
}

/// Replaces the format scores of a profile.
async fn write_scores(
    txn: &DatabaseTransaction,
    profile_id: Uuid,
    scores: Vec<ProfileFormatScore>,
    now: UtcSeconds,
) -> Result<(), DbErr> {
    quality_profile_custom_formats::Entity::delete_many()
        .filter(quality_profile_custom_formats::Column::QualityProfileId.eq(DbUuid(profile_id)))
        .exec(txn)
        .await?;
    for entry in scores {
        quality_profile_custom_formats::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            quality_profile_id: Set(DbUuid(profile_id)),
            format_slug: Set(entry.format_slug),
            score: Set(entry.score),
            reject: Set(entry.reject),
            inserted_at: Set(now),
            updated_at: Set(now),
        }
        .insert(txn)
        .await?;
    }
    Ok(())
}

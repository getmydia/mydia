//! Adding media from provider metadata (`Mydia.Media.Add`, `Media.create_media_item/3`)
//! and the episode persistence helpers `EpisodeFetch` uses.

use chrono::{DateTime, Utc};
use mydia_db::types::{DbDate, DbUuid, UtcSeconds};
use mydia_events::activity::{ActivityRecord, Severity};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, ConnectionTrait, EntityTrait as _,
    IntoActiveModel as _, QueryFilter as _, QueryOrder as _, QuerySelect as _, Set,
    TransactionTrait as _,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::edits::ItemUpdated;
use crate::entities::{episodes, media_items};
use crate::hooks::ProviderEpisode;
use crate::maintenance::reclassify::classify;
use crate::{Library, LibraryError};

/// The metadata resolved for a title to add. Built by the caller from the
/// metadata relay (`Add.resolve_attrs/4` + `Add.build_media_item_attrs/3`).
#[derive(Debug, Clone)]
pub struct AddMediaInput {
    /// `"movie"` or `"tv_show"`.
    pub media_type: String,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    /// The caller's primary/cross-referenced provider ids before the free-id
    /// check; `metadata_json.external_ids` carries the provider's cross-refs.
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
    pub metadata_json: Option<String>,
    /// `"tvdb"`, `"tmdb"` or `None` (TV shows only; movies stay `None`).
    pub metadata_source: Option<String>,
    pub monitored: bool,
    pub quality_profile_id: Option<Uuid>,
    pub library_path_id: Option<Uuid>,
    /// `"all"` or `"none"` for TV shows (derived from `seasonMonitoring`).
    pub monitor_new_seasons: Option<String>,
    pub episodes: Vec<ProviderEpisode>,
    pub actor_type: String,
    pub actor_id: String,
}

/// One refused field, in Elixir's changeset field name and message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddFieldError {
    pub field: String,
    pub message: String,
}

/// Why `Library::add_media` did not create an item.
#[derive(Debug, thiserror::Error)]
pub enum AddMediaError {
    #[error("the media item is invalid")]
    Validation(Vec<AddFieldError>),
    #[error(transparent)]
    Library(#[from] LibraryError),
}

/// The result of `Library::add_media`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddMediaOutcome {
    /// A new item was inserted.
    Created(Uuid),
    /// An item with one of the same provider ids already existed.
    AlreadyInLibrary(Uuid),
}

impl From<mydia_db::DbError> for AddMediaError {
    fn from(error: mydia_db::DbError) -> Self {
        Self::Library(LibraryError::Db(error))
    }
}

impl From<sea_orm::DbErr> for AddMediaError {
    fn from(error: sea_orm::DbErr) -> Self {
        Self::Library(LibraryError::Db(mydia_db::DbError::Query(error)))
    }
}

fn metadata_xrefs(metadata_json: Option<&str>) -> (Option<i32>, Option<i32>) {
    let Some(value) = metadata_json.and_then(|raw| serde_json::from_str::<Value>(raw).ok()) else {
        return (None, None);
    };
    let Some(ids) = value.get("external_ids") else {
        return (None, None);
    };
    let pick = |key: &str| {
        ids.get(key)
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
    };
    (pick("tmdb"), pick("tvdb"))
}

fn metadata_xrefs_in(metadata_json: Option<&str>) -> (Option<i32>, Option<i32>) {
    metadata_xrefs(metadata_json)
}

impl Library {
    /// `Media.Add.from_attrs/4` + `Media.create_media_item/3`: validates,
    /// detects an existing item by provider id, inserts the item and any
    /// supplied episodes, and reports the existing item when present.
    #[allow(
        clippy::too_many_lines,
        clippy::similar_names,
        reason = "the add path mirrors Elixir's validation, existing-item backfill and insert steps; TMDB and TVDB provider ids are distinct"
    )]
    pub async fn add_media(&self, input: AddMediaInput) -> Result<AddMediaOutcome, AddMediaError> {
        self.add_media_with(input, false).await
    }

    /// For a caller that already validated `library_path_id`: an import-list
    /// add has no `LibraryPathDirectory` hook in its `Library` (the import-list
    /// service validates the path when the list is saved).
    pub async fn add_media_trusting_library_path(
        &self,
        input: AddMediaInput,
    ) -> Result<AddMediaOutcome, AddMediaError> {
        self.add_media_with(input, true).await
    }

    /// [`Library::add_media`] inside the caller's transaction.
    pub async fn add_media_in(
        &self,
        txn: &sea_orm::DatabaseTransaction,
        input: AddMediaInput,
    ) -> Result<AddMediaOutcome, AddMediaError> {
        self.add_media_with_in(txn, input, false).await
    }

    #[allow(
        clippy::similar_names,
        clippy::too_many_lines,
        reason = "TMDB and TVDB ids are distinct; one add flow port of Add.from_attrs/4"
    )]
    async fn add_media_with(
        &self,
        input: AddMediaInput,
        trust_library_path: bool,
    ) -> Result<AddMediaOutcome, AddMediaError> {
        let library = self.clone();
        self.db
            .write_txn_with(move |txn| {
                Box::pin(async move {
                    library
                        .add_media_with_in(txn, input, trust_library_path)
                        .await
                })
            })
            .await
    }

    #[allow(
        clippy::similar_names,
        clippy::too_many_lines,
        reason = "TMDB and TVDB ids are distinct; one add flow port of Add.from_attrs/4"
    )]
    async fn add_media_with_in(
        &self,
        txn: &sea_orm::DatabaseTransaction,
        input: AddMediaInput,
        trust_library_path: bool,
    ) -> Result<AddMediaOutcome, AddMediaError> {
        self.validate_add_in(txn, &input, trust_library_path)
            .await?;

        let xrefs = metadata_xrefs(input.metadata_json.as_deref());
        let media_type = input.media_type.clone();

        // `Add.existing_item/2`: the caller's own ids first, then the
        // metadata's cross-referenced ids.
        let existing = match self
            .find_existing_by_ids_on(txn, &media_type, input.tmdb_id, input.tvdb_id)
            .await?
        {
            Some(item) => Some(item),
            None => {
                self.find_existing_by_ids_on(txn, &media_type, xrefs.0, xrefs.1)
                    .await?
            }
        };

        if let Some(item) = existing {
            let updated = self
                .backfill_existing_ids_on(txn, &item, input.tmdb_id, xrefs.1)
                .await?;
            return Ok(AddMediaOutcome::AlreadyInLibrary(updated.id.0));
        }

        // `ExternalIds.put_free_ids/3` for the new row: the caller's explicit
        // ids win; an absent slot takes the cross-reference when no other row
        // of the same type owns it.
        let mut tmdb_id = input.tmdb_id;
        if tmdb_id.is_none()
            && let Some(id) = xrefs.0
            && self
                .provider_id_owner_on(txn, &media_type, "tmdb", id, None)
                .await?
                .is_none()
        {
            tmdb_id = Some(id);
        }
        let mut tvdb_id = input.tvdb_id;
        if tvdb_id.is_none()
            && let Some(id) = xrefs.1
            && self
                .provider_id_owner_on(txn, &media_type, "tvdb", id, None)
                .await?
                .is_none()
        {
            tvdb_id = Some(id);
        }

        let id = Uuid::new_v4();
        let now = UtcSeconds::new(self.clock.now());
        let metadata_owned = input.metadata_json.clone();
        let metadata_source = if media_type == "tv_show" {
            input.metadata_source.clone()
        } else {
            None
        };
        let monitor_new_seasons = if media_type == "tv_show" {
            Some(
                input
                    .monitor_new_seasons
                    .clone()
                    .unwrap_or_else(|| "all".into()),
            )
        } else {
            None
        };
        let media_type_owned = media_type.clone();
        let title = input.title.clone();
        let original_title = input.original_title.clone();
        let imdb_id = input.imdb_id.clone();
        let monitored = input.monitored;
        let quality_profile_id = input.quality_profile_id;
        let library_path_id = input.library_path_id;
        let episodes_input = input.episodes.clone();

        let category = classify(&media_type_owned, metadata_owned.as_deref()).to_owned();
        let model = media_items::ActiveModel {
            id: Set(DbUuid(id)),
            r#type: Set(media_type_owned.clone()),
            title: Set(title.clone()),
            original_title: Set(original_title.clone()),
            year: Set(input.year),
            tmdb_id: Set(tmdb_id),
            imdb_id: Set(imdb_id.clone()),
            metadata: Set(metadata_owned.clone()),
            monitored: Set(Some(monitored)),
            inserted_at: Set(now),
            updated_at: Set(now),
            quality_profile_id: Set(quality_profile_id.map(DbUuid)),
            category: Set(Some(category)),
            category_override: Set(false),
            seasons_refreshed_at: Set(None),
            tvdb_id: Set(tvdb_id),
            metadata_source: Set(metadata_source.clone()),
            last_upgrade_check_at: Set(None),
            library_path_id: Set(library_path_id.map(DbUuid)),
            monitor_new_seasons: Set(monitor_new_seasons.clone()),
            season_order: Set(None),
            content_rating_age: Set(None),
            last_language_check_at: Set(None),
            download_audio_language: Set(None),
            metadata_source_pinned: Set(false),
            poster_override: Set(None),
            minimum_availability: Set(None),
        };
        let saved = model.insert(txn).await?;
        if saved.r#type == "tv_show" && !episodes_input.is_empty() {
            upsert_episodes_txn(txn, &saved, &episodes_input, now, None).await?;
        }

        self.events.publish(ActivityRecord {
            category: "media".into(),
            kind: "media_item.added".into(),
            actor_type: Some(input.actor_type.clone()),
            actor_id: Some(input.actor_id.clone()),
            resource_type: Some("media_item".into()),
            resource_id: Some(saved.id.0),
            severity: Severity::Info,
            metadata: json!({
                "title": saved.title,
                "media_type": saved.r#type,
                "year": saved.year,
                "tmdb_id": saved.tmdb_id,
            }),
        });
        // `Media.Items.create_media_item/3`: auto-approve pending requests
        // matching the new item (`MediaRequests.auto_approve_matching_requests/2`),
        // with `approved_by` the adding user when the actor is one
        // (`resolve_approved_by_id/1`).
        let approved_by = if input.actor_type == "user" {
            Uuid::parse_str(&input.actor_id).ok()
        } else {
            None
        };
        self.auto_approve_matching_requests_in(
            txn,
            &media_type,
            tmdb_id,
            tvdb_id,
            saved.id.0,
            approved_by,
        )
        .await;
        Ok(AddMediaOutcome::Created(saved.id.0))
    }

    async fn validate_add_in(
        &self,
        txn: &sea_orm::DatabaseTransaction,
        input: &AddMediaInput,
        trust_library_path: bool,
    ) -> Result<(), AddMediaError> {
        let mut errors = Vec::new();
        if input.title.trim().is_empty() {
            errors.push(AddFieldError {
                field: "title".into(),
                message: "can't be blank".into(),
            });
        }
        if !matches!(input.media_type.as_str(), "movie" | "tv_show") {
            errors.push(AddFieldError {
                field: "type".into(),
                message: "is invalid".into(),
            });
        }
        if let Some(year) = input.year {
            if year <= 1800 {
                errors.push(AddFieldError {
                    field: "year".into(),
                    message: "must be greater than 1800".into(),
                });
            } else if year >= 2200 {
                errors.push(AddFieldError {
                    field: "year".into(),
                    message: "must be less than 2200".into(),
                });
            }
        } else if input.media_type == "movie" {
            errors.push(AddFieldError {
                field: "year".into(),
                message: "is required for movies".into(),
            });
        }
        if let Some(mode) = input.monitor_new_seasons.as_deref()
            && !matches!(mode, "all" | "none")
        {
            errors.push(AddFieldError {
                field: "monitor_new_seasons".into(),
                message: "is invalid".into(),
            });
        }
        if let Some(profile_id) = input.quality_profile_id {
            let profiles = mydia_quality::profiles::profile_names_in(txn)
                .await
                .map_err(|error| {
                    AddMediaError::Library(LibraryError::Db(mydia_db::DbError::Query(
                        sea_orm::DbErr::Custom(error.to_string()),
                    )))
                })?;
            if !profiles.iter().any(|p| p.id == profile_id) {
                errors.push(AddFieldError {
                    field: "quality_profile_id".into(),
                    message: "does not exist".into(),
                });
            }
        }
        if let Some(path_id) = input.library_path_id
            && !trust_library_path
        {
            let exists = match &self.paths {
                Some(paths) => paths
                    .roots_in(txn, &[path_id])
                    .await
                    .map_err(LibraryError::LibraryPaths)
                    .map_err(AddMediaError::Library)?
                    .contains_key(&path_id),
                None => false,
            };
            if !exists {
                errors.push(AddFieldError {
                    field: "library_path_id".into(),
                    message: "does not exist".into(),
                });
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(AddMediaError::Validation(errors))
        }
    }

    #[allow(
        clippy::similar_names,
        reason = "TMDB and TVDB provider ids are distinct"
    )]
    async fn find_existing_by_ids_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        media_type: &str,
        tmdb: Option<i32>,
        tvdb: Option<i32>,
    ) -> Result<Option<media_items::Model>, LibraryError> {
        if let Some(id) = tvdb
            && let Some(item) = media_items::Entity::find()
                .filter(media_items::Column::Type.eq(media_type))
                .filter(media_items::Column::TvdbId.eq(id))
                .order_by_asc(media_items::Column::InsertedAt)
                .order_by_asc(media_items::Column::Id)
                .one(conn)
                .await?
        {
            return Ok(Some(item));
        }
        if let Some(id) = tmdb
            && let Some(item) = media_items::Entity::find()
                .filter(media_items::Column::Type.eq(media_type))
                .filter(media_items::Column::TmdbId.eq(id))
                .order_by_asc(media_items::Column::InsertedAt)
                .order_by_asc(media_items::Column::Id)
                .one(conn)
                .await?
        {
            return Ok(Some(item));
        }
        Ok(None)
    }

    async fn provider_id_owner_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        media_type: &str,
        provider: &str,
        id: i32,
        exclude: Option<Uuid>,
    ) -> Result<Option<Uuid>, LibraryError> {
        let mut query =
            media_items::Entity::find().filter(media_items::Column::Type.eq(media_type));
        query = if provider == "tvdb" {
            query.filter(media_items::Column::TvdbId.eq(id))
        } else {
            query.filter(media_items::Column::TmdbId.eq(id))
        };
        if let Some(exclude) = exclude {
            query = query.filter(media_items::Column::Id.ne(DbUuid(exclude)));
        }
        Ok(query.one(conn).await?.map(|row| row.id.0))
    }

    /// `Add.backfill_ids/3`: fill the existing row's absent provider id when
    /// the cross-reference is free, and report it. A row that gains an id is
    /// updated with the "Cross-referenced provider id" reason.
    #[allow(
        clippy::similar_names,
        reason = "TMDB and TVDB provider ids are distinct"
    )]
    async fn backfill_existing_ids_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        item: &media_items::Model,
        tmdb: Option<i32>,
        xref_tvdb: Option<i32>,
    ) -> Result<media_items::Model, LibraryError> {
        let mut changes = Vec::new();
        let mut new_tmdb = item.tmdb_id;
        if new_tmdb.is_none()
            && let Some(id) = tmdb
            && self
                .provider_id_owner_on(conn, &item.r#type, "tmdb", id, Some(item.id.0))
                .await?
                .is_none()
        {
            new_tmdb = Some(id);
            changes.push(("tmdb_id", item.tmdb_id, new_tmdb));
        }
        let mut new_tvdb = item.tvdb_id;
        if new_tvdb.is_none()
            && let Some(id) = xref_tvdb
            && self
                .provider_id_owner_on(conn, &item.r#type, "tvdb", id, Some(item.id.0))
                .await?
                .is_none()
        {
            new_tvdb = Some(id);
            changes.push(("tvdb_id", item.tvdb_id, new_tvdb));
        }
        if changes.is_empty() {
            return Ok(item.clone());
        }
        let now = UtcSeconds::new(self.clock.now());
        let mut active = item.clone().into_active_model();
        active.tmdb_id = Set(new_tmdb);
        active.tvdb_id = Set(new_tvdb);
        active.updated_at = Set(now);
        let saved = active.update(conn).await?;
        let mut change_map = Map::new();
        for (field, old, new) in changes {
            change_map.insert(field.into(), json!({"old": old, "new": new}));
        }
        self.events.publish(ActivityRecord {
            category: "media".into(),
            kind: "media_item.updated".into(),
            // Elixir's `Add.backfill_ids/3` calls `update_media_item(scope, ...)`
            // with no actor options, which defaults to system/media_context.
            actor_type: Some("system".into()),
            actor_id: Some("media_context".into()),
            resource_type: Some("media_item".into()),
            resource_id: Some(saved.id.0),
            severity: Severity::Info,
            metadata: json!({
                "title": saved.title,
                "media_type": saved.r#type,
                "reason": "Cross-referenced provider id",
                "changes": Value::Object(change_map),
            }),
        });
        self.events.publish(ItemUpdated { id: saved.id.0 });
        Ok(saved)
    }

    /// Persist fetched episodes for `show_id` (`EpisodeSync.upsert_episodes_from_season/3`):
    /// create missing rows or refresh existing ones, computing new episodes'
    /// monitored flag from the show and season state.
    pub async fn upsert_episodes(
        &self,
        show_id: Uuid,
        episodes_data: &[ProviderEpisode],
    ) -> Result<usize, LibraryError> {
        let (count, _changes) = self
            .upsert_episodes_with_title_changes(show_id, episodes_data)
            .await?;
        Ok(count)
    }

    /// `EpisodeSync.upsert_season_episodes/3` (`EpisodeSync.refresh_episodes_for_tv_show/2`
    /// and `refresh_seasons/3`): the episode upsert plus the title changes it
    /// wrote, so a refresh can report `media_item.episode_titles_updated` and
    /// rewrite `.nfo` sidecars. The public [`upsert_episodes`](Self::upsert_episodes)
    /// keeps the `{:ok, count}` contract for callers that do not report titles.
    pub async fn upsert_episodes_with_title_changes(
        &self,
        show_id: Uuid,
        episodes_data: &[ProviderEpisode],
    ) -> Result<(usize, Vec<EpisodeTitleChange>), LibraryError> {
        let now = UtcSeconds::new(self.clock.now());
        let episodes_owned = episodes_data.to_vec();
        let result = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let Some(show) = media_items::Entity::find_by_id(DbUuid(show_id))
                        .one(txn)
                        .await?
                    else {
                        return Ok((0, Vec::new()));
                    };
                    upsert_episodes_txn(txn, &show, &episodes_owned, now, None).await
                })
            })
            .await?;
        Ok(result)
    }

    /// `Media.create_media_item/3`'s `apply_initial_season_monitoring/2`.
    /// Returns how many episode rows were written.
    pub async fn apply_initial_season_monitoring(
        &self,
        show_id: Uuid,
        mode: &str,
    ) -> Result<u64, LibraryError> {
        if mode == "all" {
            return Ok(0);
        }
        let show = media_items::Entity::find_by_id(DbUuid(show_id))
            .one(self.db.conn())
            .await?
            .ok_or(LibraryError::NotFound)?;
        if show.monitored == Some(false) {
            return Ok(0);
        }
        let eps = episodes::Entity::find()
            .filter(episodes::Column::MediaItemId.eq(DbUuid(show_id)))
            .order_by_asc(episodes::Column::SeasonNumber)
            .order_by_asc(episodes::Column::EpisodeNumber)
            .all(self.db.conn())
            .await?;
        if eps.is_empty() {
            if matches!(mode, "future" | "none") {
                self.events.publish(ActivityRecord {
                    category: "media".into(),
                    kind: "media_item.updated".into(),
                    actor_type: Some("user".into()),
                    actor_id: Some("media_context".into()),
                    resource_type: Some("media_item".into()),
                    resource_id: Some(show.id.0),
                    severity: Severity::Info,
                    metadata: json!({
                        "title": show.title,
                        "media_type": show.r#type,
                        "reason": format!("Applied '{mode}' monitoring to episodes"),
                    }),
                });
            }
            return Ok(0);
        }
        let today = self.clock.now().date_naive();
        let latest = eps
            .iter()
            .map(|e| e.season_number)
            .filter(|n| *n > 0)
            .max()
            .unwrap_or(0);
        let (on, off): (Vec<_>, Vec<_>) = eps.into_iter().partition(|e| match mode {
            "future" => e.season_number > 0 && e.air_date.is_some_and(|d| d.0 > today),
            "none" => false,
            "first" => e.season_number == 1,
            "latest" => e.season_number == latest && e.season_number > 0,
            _ => e.monitored.unwrap_or(false),
        });
        let now = UtcSeconds::new(self.clock.now());
        let mut written = 0u64;
        for (rows, monitored) in [(on, true), (off, false)] {
            let ids: Vec<DbUuid> = rows.into_iter().map(|e| e.id).collect();
            for chunk in ids.chunks(500) {
                written += episodes::Entity::update_many()
                    .col_expr(episodes::Column::Monitored, Expr::value(monitored))
                    .col_expr(episodes::Column::UpdatedAt, Expr::value(now))
                    .filter(episodes::Column::Id.is_in(chunk.to_vec()))
                    .exec(self.db.conn())
                    .await?
                    .rows_affected;
            }
        }
        if written > 0 {
            self.events.publish(ItemUpdated { id: show_id });
        }
        // `apply_initial_season_monitoring/2` routes "future" and "none"
        // through `Monitoring.apply_episode_monitoring/2`, which always writes
        // this audit record (as user/media_context); "all", "first" and
        // "latest" write none.
        if matches!(mode, "future" | "none") {
            self.events.publish(ActivityRecord {
                category: "media".into(),
                kind: "media_item.updated".into(),
                actor_type: Some("user".into()),
                actor_id: Some("media_context".into()),
                resource_type: Some("media_item".into()),
                resource_id: Some(show.id.0),
                severity: Severity::Info,
                metadata: json!({
                    "title": show.title,
                    "media_type": show.r#type,
                    "reason": format!("Applied '{mode}' monitoring to episodes"),
                }),
            });
        }
        Ok(written)
    }

    /// `EpisodeSync.stamp_seasons_refreshed/1`: records that the show's
    /// seasons were successfully fetched.
    pub async fn mark_seasons_refreshed(&self, show_id: Uuid) -> Result<(), LibraryError> {
        let now = UtcSeconds::new(self.clock.now());
        media_items::Entity::update_many()
            .col_expr(
                media_items::Column::SeasonsRefreshedAt,
                Expr::value(Some(now)),
            )
            .filter(media_items::Column::Id.eq(DbUuid(show_id)))
            .exec(self.db.conn())
            .await?;
        Ok(())
    }
}

pub(crate) async fn upsert_episodes_txn(
    txn: &sea_orm::DatabaseTransaction,
    show: &media_items::Model,
    episodes_data: &[ProviderEpisode],
    now: UtcSeconds,
    monitor_new: Option<bool>,
) -> Result<(usize, Vec<EpisodeTitleChange>), mydia_db::DbError> {
    let mut written = 0usize;
    let mut changes = Vec::new();
    for ep in episodes_data {
        let existing = find_existing_episode(txn, show.id, ep).await?;
        match existing {
            None => {
                let monitored = match monitor_new {
                    Some(monitored) => monitored,
                    None => should_monitor_new_episode(txn, show, ep.season_number).await?,
                };
                let model = episodes::ActiveModel {
                    id: Set(DbUuid(Uuid::new_v4())),
                    media_item_id: Set(show.id),
                    season_number: Set(ep.season_number),
                    episode_number: Set(ep.episode_number),
                    title: Set(ep.title.clone()),
                    air_date: Set(ep.air_date.map(DbDate)),
                    metadata: Set(ep.metadata_json.clone()),
                    monitored: Set(Some(monitored)),
                    inserted_at: Set(now),
                    updated_at: Set(now),
                    last_upgrade_check_at: Set(None),
                    absolute_number: Set(ep.absolute_number),
                    provider_episode_id: Set(ep.provider_episode_id.clone()),
                    last_language_check_at: Set(None),
                };
                // A failed insert (a unique coordinate) must not abort the
                // surrounding transaction, as Elixir swallows the changeset
                // error and keeps the rows already written.
                let sp = txn.begin().await?;
                if model.insert(&sp).await.is_ok() {
                    sp.commit().await?;
                    written += 1;
                } else {
                    let _ = sp.rollback().await;
                }
            }
            Some(row) => {
                let old_title = row.title.clone();
                let mut am = row.into_active_model();
                am.season_number = Set(ep.season_number);
                am.episode_number = Set(ep.episode_number);
                am.title = Set(ep.title.clone());
                am.air_date = Set(ep.air_date.map(DbDate));
                am.metadata = Set(ep.metadata_json.clone());
                am.absolute_number = Set(ep.absolute_number);
                am.provider_episode_id = Set(ep.provider_episode_id.clone());
                am.updated_at = Set(now);
                let sp = txn.begin().await?;
                if am.update(&sp).await.is_ok() {
                    sp.commit().await?;
                    written += 1;
                    if episode_title_change(old_title.as_deref(), ep.title.as_deref()) {
                        changes.push(EpisodeTitleChange {
                            season: ep.season_number,
                            episode: ep.episode_number,
                            old: old_title,
                            new: ep.title.clone(),
                        });
                    }
                } else {
                    let _ = sp.rollback().await;
                }
            }
        }
    }
    Ok((written, changes))
}

/// `Mydia.Media.EpisodePlaceholder.title_change?/2`: true when replacing
/// `old` with `new` is worth reporting (the new title is real and differs
/// from the old one ignoring surrounding whitespace).
fn episode_title_change(old: Option<&str>, new: Option<&str>) -> bool {
    use std::sync::LazyLock;
    #[expect(clippy::expect_used, reason = "literal pattern is valid")]
    static NUMBERED: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)^episode\s*#?\d+$").expect("numbered episode title regex")
    });
    let placeholder = |title: Option<&str>| match title {
        None => true,
        Some(raw) => {
            let normalized = raw.trim().to_ascii_lowercase();
            normalized.is_empty()
                || matches!(normalized.as_str(), "tba" | "tbd" | "tbc")
                || NUMBERED.is_match(&normalized)
        }
    };
    !placeholder(new) && old.map_or("", str::trim) != new.map_or("", str::trim)
}

async fn find_existing_episode(
    txn: &sea_orm::DatabaseTransaction,
    show_id: DbUuid,
    ep: &ProviderEpisode,
) -> Result<Option<episodes::Model>, mydia_db::DbError> {
    if let Some(provider_id) = ep.provider_episode_id.as_deref()
        && let Some(row) = episodes::Entity::find()
            .filter(episodes::Column::MediaItemId.eq(show_id))
            .filter(episodes::Column::ProviderEpisodeId.eq(provider_id))
            .one(txn)
            .await?
    {
        return Ok(Some(row));
    }
    let by_number = episodes::Entity::find()
        .filter(episodes::Column::MediaItemId.eq(show_id))
        .filter(episodes::Column::SeasonNumber.eq(ep.season_number))
        .filter(episodes::Column::EpisodeNumber.eq(ep.episode_number))
        .one(txn)
        .await?;
    Ok(match (by_number, ep.provider_episode_id.is_some()) {
        (Some(row), true) if row.provider_episode_id.is_none() => Some(row),
        (Some(row), false) => Some(row),
        _ => None,
    })
}

async fn should_monitor_new_episode(
    txn: &sea_orm::DatabaseTransaction,
    show: &media_items::Model,
    season_number: i32,
) -> Result<bool, mydia_db::DbError> {
    if show.monitored == Some(false) {
        return Ok(false);
    }
    let flags: Vec<Option<bool>> = episodes::Entity::find()
        .select_only()
        .column(episodes::Column::Monitored)
        .filter(episodes::Column::MediaItemId.eq(show.id))
        .filter(episodes::Column::SeasonNumber.eq(season_number))
        .into_tuple()
        .all(txn)
        .await?;
    if flags.is_empty() {
        let default = show.monitor_new_seasons.as_deref().unwrap_or("all");
        Ok(season_number > 0 && default == "all")
    } else {
        Ok(flags.into_iter().any(|flag| flag == Some(true)))
    }
}

/// One episode title change an upsert wrote (`EpisodeSync.maybe_add_title_change/3`):
/// the old title (could be nil), the new real title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeTitleChange {
    pub season: i32,
    pub episode: i32,
    pub old: Option<String>,
    pub new: Option<String>,
}

/// The provider metadata written onto an item by a refresh
/// (`Mydia.Media.Refresh.write_metadata/5`).
#[derive(Debug, Clone)]
pub struct RefreshedMetadata {
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub imdb_id: Option<String>,
    pub metadata_json: Option<String>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub metadata_source: Option<String>,
    pub content_rating_age: Option<i32>,
    pub reason: String,
    pub actor_type: String,
    pub actor_id: String,
}

/// The identity fields a metadata write sets (`Refresh.identity_attrs/1` plus
/// the provider ids), shared by a refresh, Fix Match's movie write and the
/// provider switch's show write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderIdWrite {
    /// Keep a stored id when the field's value is `None`, and fill absent ids
    /// from the metadata's free cross-reference, reporting ids another item
    /// owns (`Refresh.write_metadata` and movie fix match).
    PreserveAndFill,
    /// Set both id columns to the write's values, without free-id fill (the
    /// provider switch clears the old provider's id).
    Replace,
}

#[derive(Debug, Clone)]
pub(crate) struct IdentityWrite {
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub imdb_id: Option<String>,
    pub metadata_json: Option<String>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub provider_ids: ProviderIdWrite,
    pub metadata_source: Option<String>,
    /// `None` leaves the pin untouched (refresh and movie fix match); the
    /// provider switch sets it.
    pub metadata_source_pinned: Option<bool>,
    pub clear_season_order: bool,
    pub reclassify: bool,
    pub content_rating_age: Option<i32>,
    pub reason: String,
    pub actor_type: String,
    pub actor_id: String,
}

pub(crate) struct IdentityWriteOutcome {
    pub old: media_items::Model,
    pub saved: media_items::Model,
    pub conflicts: Vec<(String, i32, Uuid, String)>,
}

/// The database half of an identity write, over `txn` so a caller can fold
/// it into its own transaction (the provider switch).
#[allow(
    clippy::similar_names,
    clippy::too_many_lines,
    reason = "one transaction port of write_metadata and reclassify_after_refresh; TMDB, TVDB and IMDB ids"
)]
pub(crate) async fn write_identity_txn(
    txn: &sea_orm::DatabaseTransaction,
    item_id: Uuid,
    write: &IdentityWrite,
    now: UtcSeconds,
) -> Result<Option<IdentityWriteOutcome>, mydia_db::DbError> {
    let Some(row) = media_items::Entity::find_by_id(DbUuid(item_id))
        .one(txn)
        .await?
    else {
        return Ok(None);
    };
    let old = row.clone();
    let new_category = if write.reclassify && !row.category_override {
        Some(classify(&row.r#type, write.metadata_json.as_deref()).to_owned())
    } else {
        row.category.clone()
    };
    let mut new_tmdb = write.tmdb_id;
    let mut new_tvdb = write.tvdb_id;
    let mut conflicts: Vec<(String, i32, Uuid, String)> = Vec::new();
    if write.provider_ids == ProviderIdWrite::PreserveAndFill {
        let xrefs = metadata_xrefs_in(write.metadata_json.as_deref());
        // `Refresh.write_metadata/4`: the attrs carry the fetched provider id,
        // then `ExternalIds.put_free_ids/3` fills every *absent* provider id
        // with the metadata's free cross-reference, so a free cross-reference
        // replaces a stored id of the other provider (an id another item owns
        // is reported and left out).
        for (provider, slot, xref) in [
            ("tmdb", &mut new_tmdb, xrefs.0),
            ("tvdb", &mut new_tvdb, xrefs.1),
        ] {
            if slot.is_some() {
                continue;
            }
            let Some(id) = xref else {
                continue;
            };
            let column = if provider == "tmdb" {
                media_items::Column::TmdbId
            } else {
                media_items::Column::TvdbId
            };
            let owner = media_items::Entity::find()
                .filter(media_items::Column::Type.eq(&old.r#type))
                .filter(column.eq(id))
                .filter(media_items::Column::Id.ne(old.id))
                .one(txn)
                .await?;
            match owner {
                None => *slot = Some(id),
                Some(other) => {
                    conflicts.push((provider.to_owned(), id, other.id.0, other.title.clone()));
                }
            }
        }
    }
    let (new_tmdb, new_tvdb) = if write.provider_ids == ProviderIdWrite::PreserveAndFill {
        (new_tmdb.or(old.tmdb_id), new_tvdb.or(old.tvdb_id))
    } else {
        (new_tmdb, new_tvdb)
    };
    let title = write.title.clone().unwrap_or_else(|| old.title.clone());
    let mut am = row.into_active_model();
    am.title = Set(title);
    am.original_title = Set(write.original_title.clone());
    am.year = Set(write.year);
    // `Refresh.identity_attrs/1` writes `metadata.imdb_id` as is, a nil
    // included.
    am.imdb_id = Set(write.imdb_id.clone());
    am.metadata = Set(write.metadata_json.clone());
    am.tmdb_id = Set(new_tmdb);
    am.tvdb_id = Set(new_tvdb);
    if old.r#type == "tv_show"
        && let Some(source) = &write.metadata_source
    {
        am.metadata_source = Set(Some(source.clone()));
    }
    if let Some(pinned) = write.metadata_source_pinned {
        am.metadata_source_pinned = Set(pinned);
    }
    if write.clear_season_order {
        am.season_order = Set(None);
    }
    am.content_rating_age = Set(write.content_rating_age);
    am.category = Set(new_category);
    am.updated_at = Set(now);
    let saved = am.update(txn).await?;
    Ok(Some(IdentityWriteOutcome {
        old,
        saved,
        conflicts,
    }))
}

impl Library {
    /// Publishes what an identity write did after its transaction committed:
    /// duplicate-provider warnings, the `media_item.updated` audit record and
    /// `ItemUpdated`. Returns the saved row.
    pub(crate) fn publish_identity_write(
        &self,
        outcome: IdentityWriteOutcome,
        write: &IdentityWrite,
    ) -> media_items::Model {
        let IdentityWriteOutcome {
            old,
            saved,
            conflicts,
        } = outcome;
        for (provider, provider_id, owner_id, existing_title) in conflicts {
            tracing::warn!(
                provider,
                provider_id,
                media_item_id = %owner_id,
                existing_title,
                incoming_title = %saved.title,
                "[ExternalIds] provider id is already owned by another media item"
            );
            self.events.publish(ActivityRecord {
                category: "media".into(),
                kind: "media_item.duplicate_provider_id".into(),
                actor_type: Some("system".into()),
                actor_id: Some("external_ids".into()),
                resource_type: Some("media_item".into()),
                resource_id: Some(owner_id),
                severity: Severity::Warning,
                metadata: json!({
                    "provider": provider,
                    "provider_id": provider_id,
                    "existing_title": existing_title,
                    "incoming_title": saved.title,
                }),
            });
        }
        let mut changes = Map::new();
        let mut put = |field: &str, old_v: Value, new_v: Value| {
            if old_v != new_v {
                changes.insert(field.to_owned(), json!({"old": old_v, "new": new_v}));
            }
        };
        put("title", json!(old.title), json!(saved.title));
        put(
            "original_title",
            json!(old.original_title),
            json!(saved.original_title),
        );
        put("year", json!(old.year), json!(saved.year));
        put("imdb_id", json!(old.imdb_id), json!(saved.imdb_id));
        put("tmdb_id", json!(old.tmdb_id), json!(saved.tmdb_id));
        put("tvdb_id", json!(old.tvdb_id), json!(saved.tvdb_id));
        put("category", json!(old.category), json!(saved.category));
        let mut metadata = Map::new();
        metadata.insert("title".into(), json!(saved.title));
        metadata.insert("media_type".into(), json!(saved.r#type));
        metadata.insert("reason".into(), json!(write.reason));
        if !changes.is_empty() {
            metadata.insert("changes".into(), Value::Object(changes));
        }
        self.events.publish(ActivityRecord {
            category: "media".into(),
            kind: "media_item.updated".into(),
            actor_type: Some(write.actor_type.clone()),
            actor_id: Some(write.actor_id.clone()),
            resource_type: Some("media_item".into()),
            resource_id: Some(saved.id.0),
            severity: Severity::Info,
            metadata: Value::Object(metadata),
        });
        self.events.publish(ItemUpdated { id: saved.id.0 });
        saved
    }

    /// [`write_identity_txn`] in its own transaction, followed by
    /// [`Library::publish_identity_write`].
    pub(crate) async fn write_identity_update(
        &self,
        item_id: Uuid,
        write: IdentityWrite,
    ) -> Result<media_items::Model, LibraryError> {
        let now = UtcSeconds::new(self.clock.now());
        let write_for_txn = write.clone();
        let outcome = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move { write_identity_txn(txn, item_id, &write_for_txn, now).await })
            })
            .await?;
        let Some(outcome) = outcome else {
            return Err(LibraryError::NotFound);
        };
        Ok(self.publish_identity_write(outcome, &write))
    }

    /// `Refresh.write_metadata/5` plus `Refresh.reclassify_after_refresh/1`:
    /// writes the refreshed provider fields and metadata, derives and stores
    /// `content_rating_age`, reclassifies unless the category is overridden,
    /// records the `media_item.updated` audit record and publishes
    /// `ItemUpdated`.
    pub async fn apply_refreshed_metadata(
        &self,
        item_id: Uuid,
        update: RefreshedMetadata,
    ) -> Result<(), LibraryError> {
        let write = IdentityWrite {
            title: Some(update.title),
            original_title: update.original_title,
            year: update.year,
            imdb_id: update.imdb_id,
            metadata_json: update.metadata_json,
            tmdb_id: update.tmdb_id,
            tvdb_id: update.tvdb_id,
            provider_ids: ProviderIdWrite::PreserveAndFill,
            metadata_source: update.metadata_source,
            metadata_source_pinned: None,
            clear_season_order: false,
            reclassify: true,
            content_rating_age: update.content_rating_age,
            reason: update.reason,
            actor_type: update.actor_type,
            actor_id: update.actor_id,
        };
        self.write_identity_update(item_id, write).await?;
        Ok(())
    }

    /// `TitleMatch.select_and_update_provider_id/3` + `Items.update_media_item/4`:
    /// persists a provider id recovered by a title search. A TV show that
    /// adopts a TVDB id is switched to TVDB, recording `metadata_source =
    /// "tvdb"` so later refreshes resolve the switched provider, and the
    /// update records Elixir's `media_item.updated` audit entry with the
    /// given reason (normally "Provider ID recovered").
    #[allow(clippy::similar_names, reason = "TMDB and TVDB ids")]
    pub async fn apply_recovered_provider_id(
        &self,
        item_id: Uuid,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
        reason: &str,
    ) -> Result<(), LibraryError> {
        let now = UtcSeconds::new(self.clock.now());
        let reason = reason.to_owned();
        let outcome = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let Some(row) = media_items::Entity::find_by_id(DbUuid(item_id))
                        .one(txn)
                        .await?
                    else {
                        return Ok(None);
                    };
                    let old = row.clone();
                    let mut am = row.into_active_model();
                    if let Some(id) = tmdb_id {
                        am.tmdb_id = Set(Some(id));
                    }
                    if let Some(id) = tvdb_id {
                        am.tvdb_id = Set(Some(id));
                    }
                    if old.r#type == "tv_show" && tvdb_id.is_some() {
                        am.metadata_source = Set(Some("tvdb".to_owned()));
                    }
                    am.updated_at = Set(now);
                    let saved = am.update(txn).await?;
                    Ok(Some((old, saved)))
                })
            })
            .await?;
        let Some((old, saved)) = outcome else {
            return Err(LibraryError::NotFound);
        };
        let mut changes = Map::new();
        if old.tmdb_id != saved.tmdb_id {
            changes.insert(
                "tmdb_id".to_owned(),
                json!({"old": old.tmdb_id, "new": saved.tmdb_id}),
            );
        }
        if old.tvdb_id != saved.tvdb_id {
            changes.insert(
                "tvdb_id".to_owned(),
                json!({"old": old.tvdb_id, "new": saved.tvdb_id}),
            );
        }
        let mut metadata = Map::new();
        metadata.insert("title".into(), json!(saved.title));
        metadata.insert("media_type".into(), json!(saved.r#type));
        metadata.insert("reason".into(), json!(reason));
        if !changes.is_empty() {
            metadata.insert("changes".into(), Value::Object(changes));
        }
        self.events.publish(ActivityRecord {
            category: "media".into(),
            kind: "media_item.updated".into(),
            actor_type: Some("system".into()),
            actor_id: Some("media_context".into()),
            resource_type: Some("media_item".into()),
            resource_id: Some(saved.id.0),
            severity: Severity::Info,
            metadata: Value::Object(metadata),
        });
        self.events.publish(ItemUpdated { id: saved.id.0 });
        Ok(())
    }

    /// `ContentRatingFetch.store_rating/2`: stores the fetched certification
    /// in `metadata.content_rating` and its derived age in
    /// `content_rating_age`. A bare update: no activity record, as Elixir.
    pub async fn set_content_rating(
        &self,
        item_id: Uuid,
        rating: &str,
        age: Option<i32>,
    ) -> Result<(), LibraryError> {
        let now = UtcSeconds::new(self.clock.now());
        let rating = rating.to_owned();
        let changed = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let Some(row) = media_items::Entity::find_by_id(DbUuid(item_id))
                        .one(txn)
                        .await?
                    else {
                        return Ok(false);
                    };
                    let mut meta = row
                        .metadata
                        .as_deref()
                        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                        .and_then(|v| v.as_object().cloned())
                        .unwrap_or_default();
                    meta.insert("content_rating".into(), json!(rating));
                    let mut am = row.into_active_model();
                    am.metadata = Set(Some(Value::Object(meta).to_string()));
                    am.content_rating_age = Set(age);
                    am.updated_at = Set(now);
                    am.update(txn).await?;
                    Ok(true)
                })
            })
            .await?;
        if changed {
            Ok(())
        } else {
            Err(LibraryError::NotFound)
        }
    }

    /// `ContentRatingAgeBackfill.set_age/2`: sets `content_rating_age` only
    /// while the row is unchanged since it was read and still unrated, so a
    /// metadata refresh in between is never overwritten. Returns rows written.
    pub async fn set_content_rating_age_guarded(
        &self,
        item_id: Uuid,
        expected_updated_at: DateTime<Utc>,
        age: i32,
    ) -> Result<u64, LibraryError> {
        let result = media_items::Entity::update_many()
            .col_expr(
                media_items::Column::ContentRatingAge,
                Expr::value(Some(age)),
            )
            .filter(media_items::Column::Id.eq(DbUuid(item_id)))
            .filter(media_items::Column::ContentRatingAge.is_null())
            .filter(media_items::Column::UpdatedAt.eq(UtcSeconds::new(expected_updated_at)))
            .exec(self.db.conn())
            .await?;
        Ok(result.rows_affected)
    }
}

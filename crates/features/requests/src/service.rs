//! The `RequestsService`: media request submission, deduplication, approval,
//! rejection, cancellation, per-user statistics, and activity audit records.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use mydia_core::auth::{Principal, Role};
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_http::AppState;
use mydia_library::add_defaults::AddDefaultsOptions;
use mydia_library::entities::media_items;
use mydia_library::hooks::{LibraryPathDirectory, MetadataLookup};
use mydia_library::maintenance::reclassify::classify;
use mydia_library::{Library, scope};
use mydia_metadata::add::{ResolveOptions, resolve_attrs};
use mydia_metadata::image_url::image_url;
use mydia_metadata::{MediaKind, Ref};
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, Condition, ConnectionTrait, EntityTrait as _,
    PaginatorTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _, Set,
    TransactionTrait as _,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::task::JoinSet;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::media_requests;
use crate::error::RequestsError;

const USER_CHUNK: usize = 500;
const AUTO_APPROVE_NOTES: &str = "Automatically approved: title added to library";
const POSTER_BACKFILL_CONCURRENCY: usize = 4;
const POSTER_BACKFILL_TIMEOUT: Duration = Duration::from_secs(30);

/// Media types allowed on a media request (`MediaRequest.valid_media_types/0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequestMediaType {
    Movie,
    TvShow,
}

impl RequestMediaType {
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

impl fmt::Display for RequestMediaType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Request lifecycle status (`MediaRequest.valid_statuses/0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequestStatus {
    Pending,
    Approved,
    Rejected,
}

impl RequestStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "pending" => Some(Self::Pending),
            "approved" => Some(Self::Approved),
            "rejected" => Some(Self::Rejected),
            _ => None,
        }
    }
}

impl fmt::Display for RequestStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Minimal user profile displayed on a request card (requester / approver).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RequestUserView {
    pub id: Uuid,
    pub username: Option<String>,
    pub display_name: Option<String>,
    pub email: Option<String>,
}

impl RequestUserView {
    fn display_label(&self) -> Option<&str> {
        self.display_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| self.username.as_deref().filter(|s| !s.is_empty()))
            .or_else(|| self.email.as_deref().filter(|s| !s.is_empty()))
    }
}

/// API / service view of a `media_requests` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MediaRequestView {
    pub id: Uuid,
    pub media_type: RequestMediaType,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
    pub poster_path: Option<String>,
    pub poster_url: Option<String>,
    pub status: RequestStatus,
    pub requester_notes: Option<String>,
    pub admin_notes: Option<String>,
    pub rejection_reason: Option<String>,
    pub approved_at: Option<DateTime<Utc>>,
    pub rejected_at: Option<DateTime<Utc>>,
    pub requester_id: Uuid,
    pub requester: Option<RequestUserView>,
    pub approved_by_id: Option<Uuid>,
    pub approved_by: Option<RequestUserView>,
    pub media_item_id: Option<Uuid>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input for [`RequestsService::create_request`].
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateRequestInput {
    pub media_type: RequestMediaType,
    pub title: String,
    #[serde(default)]
    pub original_title: Option<String>,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default)]
    pub tmdb_id: Option<i32>,
    #[serde(default)]
    pub tvdb_id: Option<i32>,
    #[serde(default)]
    pub imdb_id: Option<String>,
    #[serde(default)]
    pub poster_path: Option<String>,
    #[serde(default)]
    pub requester_notes: Option<String>,
}

/// Input for [`RequestsService::approve_request`].
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct ApproveRequestInput {
    #[serde(default)]
    pub admin_notes: Option<String>,
    #[serde(default)]
    pub quality_profile_id: Option<Uuid>,
    #[serde(default)]
    pub library_path_id: Option<Uuid>,
    #[serde(default)]
    pub monitored: Option<bool>,
    /// `AddDefaults.season_monitoring` (`all`, `future`, `latest`, `first` or
    /// `none`); unset falls back to the admin's preference, then the instance
    /// setting.
    #[serde(default)]
    pub season_monitoring: Option<String>,
    /// `AddDefaults.search_on_add`: queue an indexer search for a newly added
    /// item; unset falls back to the admin's preference, then the instance
    /// setting.
    #[serde(default)]
    pub search_on_add: Option<bool>,
    #[serde(default)]
    pub media_item_id: Option<Uuid>,
}

/// Input for [`RequestsService::reject_request`].
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct RejectRequestInput {
    pub rejection_reason: String,
    #[serde(default)]
    pub admin_notes: Option<String>,
}

/// Request counts for a single user (`pending`, `approved`, `rejected`, `total`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UserRequestStats {
    pub user_id: Uuid,
    pub user: Option<RequestUserView>,
    pub pending: u64,
    pub approved: u64,
    pub rejected: u64,
    pub total: u64,
}

/// Aggregate request statistics with per-user breakdown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RequestStatsResponse {
    pub pending: u64,
    pub approved: u64,
    pub rejected: u64,
    pub total: u64,
    pub users: Vec<UserRequestStats>,
}

/// Context passed to [`RequestFulfillmentHook::fulfill`] when approving a request.
#[derive(Clone)]
pub struct FulfillmentContext {
    pub request: MediaRequestView,
    pub approved_by_id: Uuid,
    pub quality_profile_id: Option<Uuid>,
    pub library_path_id: Option<Uuid>,
    pub monitored: bool,
    /// Resolved `AddDefaults.season_monitoring`.
    pub season_monitoring: String,
    /// Resolved `AddDefaults.search_on_add`: a newly created item queues its
    /// search (a TV show's after its episodes land).
    pub search_on_add: bool,
    /// The server's metadata lookup hook, used to resolve the title.
    pub metadata: Option<Arc<dyn MetadataLookup>>,
    /// The server's library path directory hook (for provider selection and
    /// library path validation).
    pub library_paths: Option<Arc<dyn LibraryPathDirectory>>,
    /// The job queue, when one is wired; a TV approval queues `EpisodeFetch`.
    pub jobs: Option<mydia_jobs::Jobs>,
}

impl fmt::Debug for FulfillmentContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FulfillmentContext")
            .field("request_id", &self.request.id)
            .field("approved_by_id", &self.approved_by_id)
            .field("quality_profile_id", &self.quality_profile_id)
            .field("library_path_id", &self.library_path_id)
            .field("monitored", &self.monitored)
            .field("season_monitoring", &self.season_monitoring)
            .field("search_on_add", &self.search_on_add)
            .field("has_metadata", &self.metadata.is_some())
            .field("has_library_paths", &self.library_paths.is_some())
            .field("has_jobs", &self.jobs.is_some())
            .finish()
    }
}

/// Result returned by [`RequestFulfillmentHook::fulfill`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FulfillmentOutcome {
    /// Library `media_items.id` created for or linked to this request.
    pub media_item_id: Uuid,
    /// `true` when a new item was created; `false` when linked to an existing item.
    pub created: bool,
}

/// Optional hook registered in `Services` (`Arc<dyn RequestFulfillmentHook>`)
/// to add an approved request's media item to the library.
#[async_trait]
pub trait RequestFulfillmentHook: Send + Sync {
    async fn fulfill(&self, ctx: &FulfillmentContext) -> Result<FulfillmentOutcome, String>;
}

/// Service owning `media_requests` CRUD, deduplication, approval/rejection,
/// statistics, and audit logging.
#[derive(Clone)]
pub struct RequestsService {
    db: Db,
    clock: Arc<dyn Clock>,
    events: EventBus,
    fulfillment: Option<Arc<dyn RequestFulfillmentHook>>,
    metadata: Option<Arc<dyn MetadataLookup>>,
    library_paths: Option<Arc<dyn LibraryPathDirectory>>,
    jobs: Option<mydia_jobs::Jobs>,
    /// The library service wired with the server's config, add-preference
    /// and path hooks: resolves `AddDefaults` for an approval.
    add_defaults: Option<Library>,
    /// Request ids whose poster backfill is running, so overlapping listings
    /// do not fetch the same poster twice.
    poster_backfills: Arc<std::sync::Mutex<HashSet<Uuid>>>,
}

impl fmt::Debug for RequestsService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestsService")
            .field("has_fulfillment_hook", &self.fulfillment.is_some())
            .finish_non_exhaustive()
    }
}

impl RequestsService {
    /// Constructs a new `RequestsService` without a fulfillment hook.
    pub fn new(db: Db, clock: Arc<dyn Clock>, events: EventBus) -> Self {
        Self {
            db,
            clock,
            events,
            fulfillment: None,
            metadata: None,
            library_paths: None,
            jobs: None,
            add_defaults: None,
            poster_backfills: Arc::default(),
        }
    }

    /// Attaches an optional fulfillment hook (used when approving requests).
    #[must_use]
    pub fn with_fulfillment(mut self, hook: Arc<dyn RequestFulfillmentHook>) -> Self {
        self.fulfillment = Some(hook);
        self
    }

    /// Attaches the metadata lookup used to enforce content restrictions on
    /// submission by a restricted principal, resolve approved titles and
    /// backfill missing request posters.
    #[must_use]
    pub fn with_metadata_lookup(mut self, metadata: Arc<dyn MetadataLookup>) -> Self {
        self.metadata = Some(metadata);
        self
    }

    /// Attaches the library path directory hook.
    #[must_use]
    pub fn with_library_paths(mut self, paths: Arc<dyn LibraryPathDirectory>) -> Self {
        self.library_paths = Some(paths);
        self
    }

    /// Attaches the job queue used for TV approvals.
    #[must_use]
    pub fn with_jobs(mut self, jobs: mydia_jobs::Jobs) -> Self {
        self.jobs = Some(jobs);
        self
    }

    /// Attaches the library service that resolves `AddDefaults` for approvals
    /// (the admin's add preferences and the instance's `media.*` settings).
    #[must_use]
    pub fn with_add_defaults(mut self, library: Library) -> Self {
        self.add_defaults = Some(library);
        self
    }

    /// Builds a `RequestsService` from [`AppState`], picking up any registered
    /// [`RequestFulfillmentHook`] in `state.services`.
    pub fn from_state(state: &AppState) -> Self {
        let mut svc = state.services.get::<RequestsService>().map_or_else(
            || Self::new(state.db.clone(), state.clock.clone(), state.events.clone()),
            |arc| (*arc).clone(),
        );
        if svc.fulfillment.is_none() {
            svc.fulfillment = state.services.get::<dyn RequestFulfillmentHook>();
        }
        if svc.metadata.is_none() {
            svc.metadata = state.services.get::<dyn MetadataLookup>();
        }
        if svc.library_paths.is_none() {
            svc.library_paths = state.services.get::<dyn LibraryPathDirectory>();
        }
        if svc.jobs.is_none() {
            svc.jobs = state
                .services
                .get::<mydia_jobs::Jobs>()
                .map(|jobs| (*jobs).clone());
        }
        if svc.add_defaults.is_none() {
            svc.add_defaults = Some(Library::from_state(state));
        }
        svc
    }

    fn library(&self) -> Library {
        Library::new(self.db.clone(), self.clock.clone(), self.events.clone())
    }

    fn library_with_paths(&self, paths: Option<Arc<dyn LibraryPathDirectory>>) -> Library {
        match paths {
            Some(paths) => self.library().with_library_paths(paths),
            None => self.library(),
        }
    }

    /// Whether a user other than `user_id` has a request linked to
    /// `media_item_id` (`Deletion.in_use?/2`'s requests query).
    pub async fn referenced_by_other_users(
        &self,
        user_id: Uuid,
        media_item_id: Uuid,
    ) -> Result<bool, RequestsError> {
        let found = media_requests::Entity::find()
            .filter(media_requests::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .filter(media_requests::Column::RequesterId.ne(DbUuid(user_id)))
            .limit(1)
            .one(self.db.conn())
            .await?;
        Ok(found.is_some())
    }

    /// Submits a new media request for `principal` after validating fields,
    /// checking whether the title is already in the library, and checking for
    /// duplicate pending requests. Only guest accounts may submit requests.
    pub async fn create_request(
        &self,
        principal: &Principal,
        input: CreateRequestInput,
    ) -> Result<MediaRequestView, RequestsError> {
        let service = self.clone();
        let principal = principal.clone();
        self.db
            .write_txn_with(move |txn| {
                Box::pin(async move { service.create_request_in(txn, &principal, input).await })
            })
            .await
    }

    /// [`RequestsService::create_request`] inside the caller's transaction.
    pub async fn create_request_in(
        &self,
        txn: &sea_orm::DatabaseTransaction,
        principal: &Principal,
        input: CreateRequestInput,
    ) -> Result<MediaRequestView, RequestsError> {
        // `Authorization.can_submit_request?/1`: only guest accounts may file
        // requests; every other role is refused before any validation.
        if principal.role != Role::Guest {
            return Err(RequestsError::Forbidden);
        }
        let title = input.title.trim().to_owned();
        if title.is_empty() {
            return Err(RequestsError::Invalid("title can't be blank".to_owned()));
        }

        let original_title = clean_opt(input.original_title);
        let imdb_id = clean_opt(input.imdb_id);
        let poster_path = clean_opt(input.poster_path);
        let requester_notes = clean_opt(input.requester_notes);

        if input.tmdb_id.is_none() && input.tvdb_id.is_none() && imdb_id.is_none() {
            return Err(RequestsError::Invalid(
                "either TMDB ID, TVDB ID, or IMDB ID must be provided".to_owned(),
            ));
        }

        if !principal.is_admin() && !principal.restrictions.is_unrestricted() {
            self.authorize_restricted_request(
                principal,
                input.media_type,
                input.tmdb_id,
                input.tvdb_id,
            )
            .await?;
        }

        if self
            .exists_in_library_on(
                txn,
                Some(principal),
                input.media_type,
                input.tmdb_id,
                input.tvdb_id,
            )
            .await?
            .is_some()
        {
            return Err(RequestsError::DuplicateMedia);
        }

        if self
            .active_request_exists_on(txn, input.media_type, input.tmdb_id, input.tvdb_id)
            .await?
        {
            return Err(RequestsError::DuplicateRequest);
        }

        let now = UtcSeconds::new(self.clock.now());
        let id = Uuid::new_v4();

        let active = media_requests::ActiveModel {
            id: Set(DbUuid(id)),
            media_type: Set(input.media_type.as_str().to_owned()),
            title: Set(title),
            original_title: Set(original_title),
            year: Set(input.year),
            tmdb_id: Set(input.tmdb_id),
            tvdb_id: Set(input.tvdb_id),
            imdb_id: Set(imdb_id),
            poster_path: Set(poster_path),
            status: Set(RequestStatus::Pending.as_str().to_owned()),
            requester_notes: Set(requester_notes),
            admin_notes: Set(None),
            rejection_reason: Set(None),
            approved_at: Set(None),
            rejected_at: Set(None),
            requester_id: Set(DbUuid(principal.user_id)),
            approved_by_id: Set(None),
            media_item_id: Set(None),
            inserted_at: Set(now),
            updated_at: Set(now),
        };

        let inserted = active.insert(txn).await?;
        let view = self.enrich_one_on(txn, inserted).await?;

        self.publish_created(&view);
        Ok(view)
    }

    /// `MediaRequests.authorize_request/3`: a restricted principal may not
    /// route around the write guard by filing a request. Resolves the title's
    /// provider metadata and rejects it when out of category/rating bounds.
    #[allow(clippy::similar_names, reason = "TMDB and TVDB ids")]
    async fn authorize_restricted_request(
        &self,
        principal: &Principal,
        media_type: RequestMediaType,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
    ) -> Result<(), RequestsError> {
        let (provider_type, provider_id) = match (media_type, tmdb_id, tvdb_id) {
            (_, Some(tmdb), _) => ("tmdb", i64::from(tmdb)),
            (RequestMediaType::Movie, None, Some(_)) => {
                return Err(RequestsError::Metadata("tvdb_ref_for_movie".to_owned()));
            }
            (_, None, Some(tvdb)) => ("tvdb", i64::from(tvdb)),
            (_, None, None) => {
                return Err(RequestsError::Metadata("no_provider_id".to_owned()));
            }
        };
        let Some(metadata) = &self.metadata else {
            return Err(RequestsError::Metadata(
                "metadata lookup unavailable".to_owned(),
            ));
        };
        let fetched = metadata
            .fetch_by_ref(provider_type, provider_id, media_type.as_str(), false, None)
            .await
            .map_err(|err| RequestsError::Metadata(err.to_string()))?;
        let metadata_json = fetched.metadata_json.as_deref();
        let category = classify(media_type.as_str(), metadata_json);
        let age = content_rating_age(metadata_json);
        if writable(&principal.restrictions, category, age) {
            Ok(())
        } else {
            Err(RequestsError::Restricted)
        }
    }

    /// Lists requests belonging to `principal`, ordered newest first.
    ///
    /// Approved requests whose `media_item_id` is hidden by `principal`'s
    /// content restrictions keep their row with `media_item_id` cleared.
    pub async fn list_for_user(
        &self,
        principal: &Principal,
        status: Option<RequestStatus>,
    ) -> Result<Vec<MediaRequestView>, RequestsError> {
        self.list_for_user_filtered(principal, status, None).await
    }

    /// Lists requests belonging to `principal`, optionally filtered by `status`
    /// and/or `media_type`, ordered newest first.
    ///
    /// Approved requests whose `media_item_id` is hidden by `principal`'s
    /// content restrictions keep their row with `media_item_id` cleared.
    pub async fn list_for_user_filtered(
        &self,
        principal: &Principal,
        status: Option<RequestStatus>,
        media_type: Option<RequestMediaType>,
    ) -> Result<Vec<MediaRequestView>, RequestsError> {
        let mut query = media_requests::Entity::find()
            .filter(media_requests::Column::RequesterId.eq(DbUuid(principal.user_id)));
        if let Some(status) = status {
            query = query.filter(media_requests::Column::Status.eq(status.as_str()));
        }
        if let Some(media_type) = media_type {
            query = query.filter(media_requests::Column::MediaType.eq(media_type.as_str()));
        }
        let rows = query
            .order_by_desc(media_requests::Column::InsertedAt)
            .order_by_desc(media_requests::Column::Id)
            .all(self.db.conn())
            .await?;

        let mut views = self.enrich_many(rows).await?;
        self.backfill_posters(&views);
        self.mask_hidden_media_items(principal, &mut views).await?;
        Ok(views)
    }

    /// Lists all requests for admin review, optionally filtered by `status`
    /// and/or `requester_id`, ordered newest first.
    pub async fn list_all(
        &self,
        status: Option<RequestStatus>,
        requester_id: Option<Uuid>,
    ) -> Result<Vec<MediaRequestView>, RequestsError> {
        self.list_all_filtered(status, None, requester_id).await
    }

    /// Lists all requests for admin review, optionally filtered by `status`,
    /// `media_type`, and/or `requester_id`, ordered newest first.
    pub async fn list_all_filtered(
        &self,
        status: Option<RequestStatus>,
        media_type: Option<RequestMediaType>,
        requester_id: Option<Uuid>,
    ) -> Result<Vec<MediaRequestView>, RequestsError> {
        let mut query = media_requests::Entity::find();
        if let Some(status) = status {
            query = query.filter(media_requests::Column::Status.eq(status.as_str()));
        }
        if let Some(media_type) = media_type {
            query = query.filter(media_requests::Column::MediaType.eq(media_type.as_str()));
        }
        if let Some(requester_id) = requester_id {
            query = query.filter(media_requests::Column::RequesterId.eq(DbUuid(requester_id)));
        }
        let rows = query
            .order_by_desc(media_requests::Column::InsertedAt)
            .order_by_desc(media_requests::Column::Id)
            .all(self.db.conn())
            .await?;
        let views = self.enrich_many(rows).await?;
        self.backfill_posters(&views);
        Ok(views)
    }

    /// Fetches a single request. Non-admins may only view their own requests.
    pub async fn get_request(
        &self,
        principal: &Principal,
        id: Uuid,
    ) -> Result<MediaRequestView, RequestsError> {
        let row = media_requests::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(RequestsError::NotFound)?;

        if !principal.is_admin() && row.requester_id.0 != principal.user_id {
            return Err(RequestsError::Forbidden);
        }

        let mut view = self.enrich_one(row).await?;
        if !principal.is_admin() {
            let mut single = [view];
            self.mask_hidden_media_items(principal, &mut single).await?;
            view = single.into_iter().next().ok_or(RequestsError::NotFound)?;
        }
        Ok(view)
    }

    /// Approves a request, optionally calling [`RequestFulfillmentHook`] to add
    /// the title to the library. If the hook fails, the request is left
    /// unchanged so the admin can retry.
    ///
    /// As in Elixir's `MediaRequests.approve_request/4`, there is no
    /// pending-status guard: re-approving an already approved or previously
    /// rejected request sets the status back to `approved` and links it to the
    /// resolved (or existing) media item again.
    pub async fn approve_request(
        &self,
        admin: &Principal,
        id: Uuid,
        input: ApproveRequestInput,
    ) -> Result<MediaRequestView, RequestsError> {
        if !admin.is_admin() {
            return Err(RequestsError::Forbidden);
        }

        let row = media_requests::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(RequestsError::NotFound)?;

        let pre_view = self.enrich_one(row.clone()).await?;
        let media_type = pre_view.media_type;

        let (media_item_id, _) = self
            .resolve_approved_item(admin, &row, &input, pre_view)
            .await?;

        let now = UtcSeconds::new(self.clock.now());
        let admin_notes = clean_opt(input.admin_notes);

        let txn = self.db.conn().begin().await?;
        let update_res = media_requests::Entity::update_many()
            .col_expr(
                media_requests::Column::Status,
                Expr::value(RequestStatus::Approved.as_str()),
            )
            .col_expr(media_requests::Column::ApprovedAt, Expr::value(Some(now)))
            .col_expr(
                media_requests::Column::ApprovedById,
                Expr::value(Some(DbUuid(admin.user_id))),
            )
            .col_expr(
                media_requests::Column::AdminNotes,
                Expr::value(admin_notes.clone()),
            )
            .col_expr(
                media_requests::Column::MediaItemId,
                Expr::value(media_item_id.map(DbUuid)),
            )
            .col_expr(media_requests::Column::UpdatedAt, Expr::value(now))
            .filter(media_requests::Column::Id.eq(DbUuid(id)))
            .exec(&txn)
            .await?;

        if update_res.rows_affected == 0 {
            txn.rollback().await?;
            return Err(RequestsError::NotFound);
        }

        let updated = media_requests::Entity::find_by_id(DbUuid(id))
            .one(&txn)
            .await?
            .ok_or(RequestsError::NotFound)?;
        txn.commit().await?;

        let view = self.enrich_one(updated).await?;
        tracing::info!(
            request_id = %view.id,
            approved_by = %admin.user_id,
            media_item_id = ?view.media_item_id,
            "media request approved"
        );
        self.publish_approved(&view, false);

        if let Some(mid) = media_item_id
            && let Err(err) = self
                .auto_approve_matching_requests(
                    media_type,
                    row.tmdb_id,
                    row.tvdb_id,
                    mid,
                    Some(admin.user_id),
                    Some(id),
                    None,
                )
                .await
        {
            tracing::warn!(
                request_id = %id,
                media_item_id = %mid,
                %err,
                "failed to auto-approve sibling requests"
            );
        }

        Ok(view)
    }

    /// The item an approved request attaches to: the admin's explicit
    /// `media_item_id`, else the fulfillment hook (which may create the
    /// item), else an item already in the library matching the request's
    /// external ids.
    async fn resolve_approved_item(
        &self,
        admin: &Principal,
        row: &media_requests::Model,
        input: &ApproveRequestInput,
        pre_view: MediaRequestView,
    ) -> Result<(Option<Uuid>, bool), RequestsError> {
        if let Some(explicit_id) = input.media_item_id {
            return Ok((Some(explicit_id), false));
        }
        // The server registers `LibraryRequestFulfillment`, which resolves the
        // title's metadata and creates or links the library item; this
        // service-only fallback covers callers built without the hook.
        if let Some(hook) = &self.fulfillment {
            // `AddDefaults.resolve/3`: the admin's explicit choice, their
            // preference, the instance setting, then the hard fallback.
            let (monitored, season_monitoring, search_on_add) = match &self.add_defaults {
                Some(library) => {
                    let defaults = library
                        .resolve_add_defaults(
                            Some(admin.user_id),
                            pre_view.media_type.as_str(),
                            AddDefaultsOptions {
                                monitored: input.monitored,
                                season_monitoring: input.season_monitoring.clone(),
                                search_on_add: input.search_on_add,
                                ..AddDefaultsOptions::default()
                            },
                        )
                        .await;
                    (
                        defaults.monitored,
                        defaults.season_monitoring,
                        defaults.search_on_add,
                    )
                }
                None => (
                    input.monitored.unwrap_or(true),
                    input
                        .season_monitoring
                        .clone()
                        .unwrap_or_else(|| "all".to_owned()),
                    input.search_on_add.unwrap_or(true),
                ),
            };
            let ctx = FulfillmentContext {
                request: pre_view,
                approved_by_id: admin.user_id,
                quality_profile_id: input.quality_profile_id,
                library_path_id: input.library_path_id,
                monitored,
                season_monitoring,
                search_on_add,
                metadata: self.metadata.clone(),
                library_paths: self.library_paths.clone(),
                jobs: self.jobs.clone(),
            };
            let outcome = hook
                .fulfill(&ctx)
                .await
                .map_err(RequestsError::Fulfillment)?;
            return Ok((Some(outcome.media_item_id), outcome.created));
        }
        let existing = self
            .exists_in_library(None, pre_view.media_type, row.tmdb_id, row.tvdb_id)
            .await?;
        Ok((existing, false))
    }

    /// Rejects a request with a required `rejection_reason` and optional
    /// `admin_notes`.
    ///
    /// As in Elixir's `MediaRequests.reject_request/2`, there is no
    /// pending-status guard: an approved request can be rejected to revoke a
    /// mistaken approval. `approved_at`, `media_item_id` and any previous
    /// `rejection_reason` are left untouched, matching the changeset.
    pub async fn reject_request(
        &self,
        admin: &Principal,
        id: Uuid,
        input: RejectRequestInput,
    ) -> Result<MediaRequestView, RequestsError> {
        if !admin.is_admin() {
            return Err(RequestsError::Forbidden);
        }

        let reason = input.rejection_reason.trim().to_owned();
        if reason.is_empty() {
            return Err(RequestsError::Invalid(
                "rejection_reason can't be blank".to_owned(),
            ));
        }

        media_requests::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(RequestsError::NotFound)?;

        let now = UtcSeconds::new(self.clock.now());
        let admin_notes = clean_opt(input.admin_notes);

        let update_res = media_requests::Entity::update_many()
            .col_expr(
                media_requests::Column::Status,
                Expr::value(RequestStatus::Rejected.as_str()),
            )
            .col_expr(media_requests::Column::RejectedAt, Expr::value(Some(now)))
            .col_expr(
                media_requests::Column::ApprovedById,
                Expr::value(Some(DbUuid(admin.user_id))),
            )
            .col_expr(
                media_requests::Column::RejectionReason,
                Expr::value(Some(reason)),
            )
            .col_expr(media_requests::Column::AdminNotes, Expr::value(admin_notes))
            .col_expr(media_requests::Column::UpdatedAt, Expr::value(now))
            .filter(media_requests::Column::Id.eq(DbUuid(id)))
            .exec(self.db.conn())
            .await?;

        if update_res.rows_affected == 0 {
            return Err(RequestsError::NotFound);
        }

        let updated = media_requests::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(RequestsError::NotFound)?;

        let view = self.enrich_one(updated).await?;
        tracing::info!(
            request_id = %view.id,
            rejected_by = %admin.user_id,
            "media request rejected"
        );
        self.publish_rejected(&view);
        Ok(view)
    }

    /// Withdraws a pending request. Only the requester or an admin may cancel it,
    /// and only while its status is `pending`.
    pub async fn cancel_request(
        &self,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), RequestsError> {
        let row = media_requests::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(RequestsError::NotFound)?;

        if row.requester_id.0 != principal.user_id && !principal.is_admin() {
            return Err(RequestsError::Forbidden);
        }
        if row.status != RequestStatus::Pending.as_str() {
            return Err(RequestsError::NotPending);
        }

        let deleted = media_requests::Entity::delete_many()
            .filter(media_requests::Column::Id.eq(DbUuid(id)))
            .filter(media_requests::Column::Status.eq(RequestStatus::Pending.as_str()))
            .exec(self.db.conn())
            .await?;

        if deleted.rows_affected == 0 {
            return Err(RequestsError::NotPending);
        }
        Ok(())
    }

    /// Automatically approves pending requests matching `media_type` and primary
    /// provider IDs (`tmdb_id` / `tvdb_id`), linking them to `media_item_id`.
    #[allow(
        clippy::too_many_arguments,
        reason = "mirrors Elixir auto_approve_matching_requests options cleanly"
    )]
    #[allow(clippy::similar_names, reason = "TMDB and TVDB ids")]
    pub async fn auto_approve_matching_requests(
        &self,
        media_type: RequestMediaType,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
        media_item_id: Uuid,
        approved_by_id: Option<Uuid>,
        exclude_request_id: Option<Uuid>,
        admin_notes: Option<&str>,
    ) -> Result<Vec<MediaRequestView>, RequestsError> {
        let service = self.clone();
        let admin_notes = admin_notes.map(str::to_owned);
        self.db
            .write_txn_with(move |txn| {
                Box::pin(async move {
                    service
                        .auto_approve_matching_requests_in(
                            txn,
                            media_type,
                            tmdb_id,
                            tvdb_id,
                            media_item_id,
                            approved_by_id,
                            exclude_request_id,
                            admin_notes.as_deref(),
                        )
                        .await
                })
            })
            .await
    }

    /// [`RequestsService::auto_approve_matching_requests`] inside the caller's
    /// transaction.
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors Elixir auto_approve_matching_requests options cleanly"
    )]
    #[allow(clippy::similar_names, reason = "TMDB and TVDB ids")]
    pub async fn auto_approve_matching_requests_in(
        &self,
        txn: &sea_orm::DatabaseTransaction,
        media_type: RequestMediaType,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
        media_item_id: Uuid,
        approved_by_id: Option<Uuid>,
        exclude_request_id: Option<Uuid>,
        admin_notes: Option<&str>,
    ) -> Result<Vec<MediaRequestView>, RequestsError> {
        let Some(id_cond) = provider_id_condition(tmdb_id, tvdb_id) else {
            return Ok(Vec::new());
        };

        let mut query = media_requests::Entity::find()
            .filter(media_requests::Column::Status.eq(RequestStatus::Pending.as_str()))
            .filter(media_requests::Column::MediaType.eq(media_type.as_str()))
            .filter(id_cond);
        if let Some(exclude_id) = exclude_request_id {
            query = query.filter(media_requests::Column::Id.ne(DbUuid(exclude_id)));
        }

        let candidates = query.all(txn).await?;
        if candidates.is_empty() {
            return Ok(Vec::new());
        }

        let now = UtcSeconds::new(self.clock.now());
        let default_notes = admin_notes.unwrap_or(AUTO_APPROVE_NOTES);
        let mut approved_ids = Vec::new();

        for candidate in candidates {
            let notes = candidate
                .admin_notes
                .clone()
                .unwrap_or_else(|| default_notes.to_owned());
            let res = media_requests::Entity::update_many()
                .col_expr(
                    media_requests::Column::Status,
                    Expr::value(RequestStatus::Approved.as_str()),
                )
                .col_expr(media_requests::Column::ApprovedAt, Expr::value(Some(now)))
                .col_expr(
                    media_requests::Column::ApprovedById,
                    Expr::value(approved_by_id.map(DbUuid)),
                )
                .col_expr(
                    media_requests::Column::MediaItemId,
                    Expr::value(Some(DbUuid(media_item_id))),
                )
                .col_expr(media_requests::Column::AdminNotes, Expr::value(Some(notes)))
                .col_expr(media_requests::Column::UpdatedAt, Expr::value(now))
                .filter(media_requests::Column::Id.eq(candidate.id))
                .filter(media_requests::Column::Status.eq(RequestStatus::Pending.as_str()))
                .exec(txn)
                .await?;
            if res.rows_affected == 1 {
                approved_ids.push(candidate.id);
            }
        }

        let updated_rows = if approved_ids.is_empty() {
            Vec::new()
        } else {
            media_requests::Entity::find()
                .filter(media_requests::Column::Id.is_in(approved_ids))
                .order_by_desc(media_requests::Column::InsertedAt)
                .all(txn)
                .await?
        };

        let views = self.enrich_many_on(txn, updated_rows).await?;
        for view in &views {
            self.publish_approved(view, true);
        }
        Ok(views)
    }

    /// Returns aggregate and per-user request statistics (`pending`, `approved`,
    /// `rejected`, `total`), optionally filtered to a single `user_id`.
    pub async fn stats(
        &self,
        user_id: Option<Uuid>,
    ) -> Result<RequestStatsResponse, RequestsError> {
        let mut query = media_requests::Entity::find()
            .select_only()
            .column(media_requests::Column::RequesterId)
            .column(media_requests::Column::Status)
            .column_as(media_requests::Column::Id.count(), "cnt");

        if let Some(uid) = user_id {
            query = query.filter(media_requests::Column::RequesterId.eq(DbUuid(uid)));
        }

        let grouped: Vec<(DbUuid, String, i64)> = query
            .group_by(media_requests::Column::RequesterId)
            .group_by(media_requests::Column::Status)
            .into_tuple()
            .all(self.db.conn())
            .await?;

        let mut per_user: HashMap<Uuid, UserRequestStats> = HashMap::new();
        let mut total_pending = 0_u64;
        let mut total_approved = 0_u64;
        let mut total_rejected = 0_u64;
        let mut grand_total = 0_u64;

        for (requester_id, status, count) in grouped {
            let n = u64::try_from(count).unwrap_or(0);
            let entry = per_user
                .entry(requester_id.0)
                .or_insert_with(|| UserRequestStats {
                    user_id: requester_id.0,
                    user: None,
                    pending: 0,
                    approved: 0,
                    rejected: 0,
                    total: 0,
                });
            match RequestStatus::parse(&status) {
                Some(RequestStatus::Pending) => {
                    entry.pending += n;
                    total_pending += n;
                }
                Some(RequestStatus::Approved) => {
                    entry.approved += n;
                    total_approved += n;
                }
                Some(RequestStatus::Rejected) => {
                    entry.rejected += n;
                    total_rejected += n;
                }
                None => {}
            }
            entry.total += n;
            grand_total += n;
        }

        let user_ids: Vec<Uuid> = per_user.keys().copied().collect();
        let user_map = self.load_users(&user_ids).await?;
        let mut users: Vec<UserRequestStats> = per_user
            .into_values()
            .map(|mut s| {
                s.user = user_map.get(&s.user_id).cloned();
                s
            })
            .collect();
        users.sort_by(|a, b| {
            b.total
                .cmp(&a.total)
                .then_with(|| a.user_id.cmp(&b.user_id))
        });

        Ok(RequestStatsResponse {
            pending: total_pending,
            approved: total_approved,
            rejected: total_rejected,
            total: grand_total,
            users,
        })
    }

    /// Returns statistics for a single user.
    pub async fn user_stats(&self, user_id: Uuid) -> Result<UserRequestStats, RequestsError> {
        let resp = self.stats(Some(user_id)).await?;
        if let Some(stats) = resp.users.into_iter().next() {
            return Ok(stats);
        }
        let user_map = self.load_users(&[user_id]).await?;
        Ok(UserRequestStats {
            user_id,
            user: user_map.get(&user_id).cloned(),
            pending: 0,
            approved: 0,
            rejected: 0,
            total: 0,
        })
    }

    #[allow(clippy::similar_names, reason = "TMDB and TVDB ids")]
    async fn exists_in_library(
        &self,
        principal: Option<&Principal>,
        media_type: RequestMediaType,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
    ) -> Result<Option<Uuid>, RequestsError> {
        self.exists_in_library_on(self.db.conn(), principal, media_type, tmdb_id, tvdb_id)
            .await
    }

    #[allow(clippy::similar_names, reason = "TMDB and TVDB ids")]
    async fn exists_in_library_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        principal: Option<&Principal>,
        media_type: RequestMediaType,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
    ) -> Result<Option<Uuid>, RequestsError> {
        let mut id_cond = Condition::any();
        let mut has_cond = false;
        if let Some(tmdb) = tmdb_id {
            id_cond = id_cond.add(media_items::Column::TmdbId.eq(tmdb));
            has_cond = true;
        }
        if let Some(tvdb) = tvdb_id {
            id_cond = id_cond.add(media_items::Column::TvdbId.eq(tvdb));
            has_cond = true;
        }
        if !has_cond {
            return Ok(None);
        }

        let mut query = media_items::Entity::find()
            .select_only()
            .column(media_items::Column::Id)
            .filter(media_items::Column::Type.eq(media_type.as_str()))
            .filter(id_cond);

        if let Some(p) = principal {
            query = scope::restrict(query, p);
        }

        let found: Option<DbUuid> = query.into_tuple().one(conn).await?;
        Ok(found.map(|id| id.0))
    }

    #[allow(clippy::similar_names, reason = "TMDB and TVDB ids")]
    async fn active_request_exists_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        media_type: RequestMediaType,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
    ) -> Result<bool, RequestsError> {
        let Some(id_cond) = provider_id_condition(tmdb_id, tvdb_id) else {
            return Ok(false);
        };

        // `MediaRequests.check_duplicate_request/1`: only pending requests
        // count as duplicates, across the stable primary provider ids.
        let count = media_requests::Entity::find()
            .filter(media_requests::Column::MediaType.eq(media_type.as_str()))
            .filter(media_requests::Column::Status.eq(RequestStatus::Pending.as_str()))
            .filter(id_cond)
            .count(conn)
            .await?;

        Ok(count > 0)
    }

    /// `MediaRequests.update_poster_path/2`: stores a poster path for a
    /// request, a bare presentation write with no duplicate checks or events.
    pub async fn update_poster_path(
        &self,
        id: Uuid,
        poster_path: &str,
    ) -> Result<MediaRequestView, RequestsError> {
        self.set_poster_path(id, poster_path).await?;
        let row = media_requests::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(RequestsError::NotFound)?;
        self.enrich_one(row).await
    }

    async fn set_poster_path(&self, id: Uuid, poster_path: &str) -> Result<(), RequestsError> {
        let now = UtcSeconds::new(self.clock.now());
        media_requests::Entity::update_many()
            .col_expr(
                media_requests::Column::PosterPath,
                Expr::value(Some(poster_path.to_owned())),
            )
            .col_expr(media_requests::Column::UpdatedAt, Expr::value(now))
            .filter(media_requests::Column::Id.eq(DbUuid(id)))
            .exec(self.db.conn())
            .await?;
        Ok(())
    }

    /// `MediaRequestHelpers.backfill_poster_paths/1`, started after the
    /// listing's data is read: resolves and stores a poster for each listed
    /// request that has none and can be looked up, four at a time with a 30 s
    /// timeout per row, in a background task (Elixir renders the page first and
    /// backfills through `start_async`, so the listing never waits on the
    /// provider). The response carries `poster_path: null` for those rows and
    /// the next listing sees the stored poster. A failed fetch leaves
    /// `poster_path` nil so a later listing retries; there is no retry inside
    /// one pass. A request already being backfilled is not started again.
    fn backfill_posters(&self, views: &[MediaRequestView]) {
        let Some(metadata) = self.metadata.clone() else {
            return;
        };
        let pending: Vec<(Uuid, RequestMediaType, Option<i32>, Option<i32>)> = {
            let mut inflight = self
                .poster_backfills
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            views
                .iter()
                .filter(|view| {
                    view.poster_path.is_none() && (view.tmdb_id.is_some() || view.tvdb_id.is_some())
                })
                .filter(|view| inflight.insert(view.id))
                .map(|view| (view.id, view.media_type, view.tmdb_id, view.tvdb_id))
                .collect()
        };
        if pending.is_empty() {
            return;
        }
        let service = self.clone();
        tokio::spawn(async move {
            service.run_poster_backfill(metadata, &pending).await;
            let mut inflight = service
                .poster_backfills
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (id, ..) in &pending {
                inflight.remove(id);
            }
        });
    }

    async fn run_poster_backfill(
        &self,
        metadata: Arc<dyn MetadataLookup>,
        pending: &[(Uuid, RequestMediaType, Option<i32>, Option<i32>)],
    ) {
        let library = self.library_with_paths(self.library_paths.clone());
        for chunk in pending.chunks(POSTER_BACKFILL_CONCURRENCY) {
            let mut tasks = JoinSet::new();
            for &(id, media_type, tmdb_id, tvdb_id) in chunk {
                let metadata = metadata.clone();
                let library = library.clone();
                tasks.spawn(async move {
                    let poster = tokio::time::timeout(
                        POSTER_BACKFILL_TIMEOUT,
                        fetch_request_poster(
                            metadata.as_ref(),
                            &library,
                            media_type,
                            tmdb_id,
                            tvdb_id,
                        ),
                    )
                    .await;
                    match poster {
                        Ok(Some(path)) => Some((id, path)),
                        _ => None,
                    }
                });
            }
            while let Some(joined) = tasks.join_next().await {
                if let Ok(Some((id, path))) = joined
                    && let Err(error) = self.set_poster_path(id, &path).await
                {
                    tracing::warn!(
                        request_id = %id,
                        %error,
                        "Could not store backfilled request poster"
                    );
                }
            }
        }
    }

    async fn mask_hidden_media_items(
        &self,
        principal: &Principal,
        views: &mut [MediaRequestView],
    ) -> Result<(), RequestsError> {
        if principal.is_admin() || principal.restrictions.is_unrestricted() {
            return Ok(());
        }
        let ids: Vec<Uuid> = views.iter().filter_map(|v| v.media_item_id).collect();
        if ids.is_empty() {
            return Ok(());
        }
        let visible: HashSet<Uuid> = self
            .library()
            .visible_item_ids(principal, &ids)
            .await?
            .into_iter()
            .collect();
        for view in views {
            if let Some(mid) = view.media_item_id
                && !visible.contains(&mid)
            {
                view.media_item_id = None;
            }
        }
        Ok(())
    }

    async fn enrich_one(
        &self,
        row: media_requests::Model,
    ) -> Result<MediaRequestView, RequestsError> {
        self.enrich_one_on(self.db.conn(), row).await
    }

    async fn enrich_one_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        row: media_requests::Model,
    ) -> Result<MediaRequestView, RequestsError> {
        self.enrich_many_on(conn, vec![row])
            .await?
            .into_iter()
            .next()
            .ok_or(RequestsError::NotFound)
    }

    async fn enrich_many(
        &self,
        rows: Vec<media_requests::Model>,
    ) -> Result<Vec<MediaRequestView>, RequestsError> {
        self.enrich_many_on(self.db.conn(), rows).await
    }

    async fn enrich_many_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        rows: Vec<media_requests::Model>,
    ) -> Result<Vec<MediaRequestView>, RequestsError> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let mut user_ids = HashSet::new();
        for r in &rows {
            user_ids.insert(r.requester_id.0);
            if let Some(approver) = r.approved_by_id {
                user_ids.insert(approver.0);
            }
        }
        let ids: Vec<Uuid> = user_ids.into_iter().collect();
        let users = self.load_users_on(conn, &ids).await?;

        rows.into_iter()
            .map(|r| {
                let media_type = RequestMediaType::parse(&r.media_type).ok_or_else(|| {
                    RequestsError::Invalid(format!("invalid media_type: {}", r.media_type))
                })?;
                let status = RequestStatus::parse(&r.status).ok_or_else(|| {
                    RequestsError::Invalid(format!("invalid status: {}", r.status))
                })?;
                let requester = users.get(&r.requester_id.0).cloned();
                let approved_by = r.approved_by_id.and_then(|id| users.get(&id.0).cloned());
                let poster_url = image_url(r.poster_path.as_deref(), "w185");
                Ok(MediaRequestView {
                    id: r.id.0,
                    media_type,
                    title: r.title,
                    original_title: r.original_title,
                    year: r.year,
                    tmdb_id: r.tmdb_id,
                    tvdb_id: r.tvdb_id,
                    imdb_id: r.imdb_id,
                    poster_path: r.poster_path,
                    poster_url,
                    status,
                    requester_notes: r.requester_notes,
                    admin_notes: r.admin_notes,
                    rejection_reason: r.rejection_reason,
                    approved_at: r.approved_at.map(UtcSeconds::get),
                    rejected_at: r.rejected_at.map(UtcSeconds::get),
                    requester_id: r.requester_id.0,
                    requester,
                    approved_by_id: r.approved_by_id.map(|id| id.0),
                    approved_by,
                    media_item_id: r.media_item_id.map(|id| id.0),
                    inserted_at: r.inserted_at.get(),
                    updated_at: r.updated_at.get(),
                })
            })
            .collect()
    }

    async fn load_users(
        &self,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, RequestUserView>, RequestsError> {
        self.load_users_on(self.db.conn(), ids).await
    }

    async fn load_users_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, RequestUserView>, RequestsError> {
        let mut out = HashMap::new();
        for chunk in ids.chunks(USER_CHUNK) {
            let db_ids: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let mut select = Query::select();
            select
                .columns([
                    Alias::new("id"),
                    Alias::new("username"),
                    Alias::new("display_name"),
                    Alias::new("email"),
                ])
                .from(Alias::new("users"))
                .and_where(Expr::col(Alias::new("id")).is_in(db_ids));
            let stmt = conn.get_database_backend().build(&select);
            let rows = conn.query_all_raw(stmt).await?;
            for row in rows {
                if let Ok(id) = row.try_get::<DbUuid>("", "id") {
                    let username = row.try_get::<Option<String>>("", "username").ok().flatten();
                    let display_name = row
                        .try_get::<Option<String>>("", "display_name")
                        .ok()
                        .flatten();
                    let email = row.try_get::<Option<String>>("", "email").ok().flatten();
                    out.insert(
                        id.0,
                        RequestUserView {
                            id: id.0,
                            username,
                            display_name,
                            email,
                        },
                    );
                }
            }
        }
        Ok(out)
    }

    fn publish_created(&self, view: &MediaRequestView) {
        let mut meta = base_event_metadata(view);
        if let Some(name) = view
            .requester
            .as_ref()
            .and_then(RequestUserView::display_label)
        {
            meta.insert("requester".to_owned(), Value::String(name.to_owned()));
        }
        if let Some(notes) = &view.requester_notes {
            meta.insert("requester_notes".to_owned(), Value::String(notes.clone()));
        }
        self.events.publish(ActivityRecord {
            category: "requests".to_owned(),
            kind: "media_request.created".to_owned(),
            actor_type: Some("user".to_owned()),
            actor_id: Some(view.requester_id.to_string()),
            resource_type: Some("media_request".to_owned()),
            resource_id: Some(view.id),
            severity: Severity::Info,
            metadata: Value::Object(meta),
        });
    }

    fn publish_approved(&self, view: &MediaRequestView, auto: bool) {
        let mut meta = base_event_metadata(view);
        if let Some(name) = view
            .requester
            .as_ref()
            .and_then(RequestUserView::display_label)
        {
            meta.insert("requester".to_owned(), Value::String(name.to_owned()));
        }
        if !auto
            && let Some(name) = view
                .approved_by
                .as_ref()
                .and_then(RequestUserView::display_label)
        {
            meta.insert("approved_by".to_owned(), Value::String(name.to_owned()));
        }
        meta.insert("auto".to_owned(), Value::Bool(auto));
        if let Some(notes) = &view.requester_notes {
            meta.insert("requester_notes".to_owned(), Value::String(notes.clone()));
        }

        let (actor_type, actor_id) = if auto {
            (Some("system".to_owned()), Some("auto_approve".to_owned()))
        } else {
            (
                view.approved_by_id.map(|_| "user".to_owned()),
                view.approved_by_id.map(|id| id.to_string()),
            )
        };

        self.events.publish(ActivityRecord {
            category: "requests".to_owned(),
            kind: "media_request.approved".to_owned(),
            actor_type,
            actor_id,
            resource_type: Some("media_request".to_owned()),
            resource_id: Some(view.id),
            severity: Severity::Info,
            metadata: Value::Object(meta),
        });
    }

    fn publish_rejected(&self, view: &MediaRequestView) {
        let mut meta = base_event_metadata(view);
        if let Some(name) = view
            .requester
            .as_ref()
            .and_then(RequestUserView::display_label)
        {
            meta.insert("requester".to_owned(), Value::String(name.to_owned()));
        }
        if let Some(name) = view
            .approved_by
            .as_ref()
            .and_then(RequestUserView::display_label)
        {
            meta.insert("approved_by".to_owned(), Value::String(name.to_owned()));
        }
        if let Some(notes) = &view.requester_notes {
            meta.insert("requester_notes".to_owned(), Value::String(notes.clone()));
        }
        if let Some(reason) = &view.rejection_reason {
            meta.insert("rejection_reason".to_owned(), Value::String(reason.clone()));
        }

        self.events.publish(ActivityRecord {
            category: "requests".to_owned(),
            kind: "media_request.rejected".to_owned(),
            actor_type: view.approved_by_id.map(|_| "user".to_owned()),
            actor_id: view.approved_by_id.map(|id| id.to_string()),
            resource_type: Some("media_request".to_owned()),
            resource_id: Some(view.id),
            severity: Severity::Info,
            metadata: Value::Object(meta),
        });
    }
}

/// `MediaRequestHelpers.fetch_request_metadata/1` for a poster: the request's
/// provider ref (TMDB wins, else TVDB), resolved through the shared add
/// resolution (so a TVDB-primary show gets TVDB's poster). `None` for an
/// IMDb-only ref or a failed fetch.
#[allow(clippy::similar_names, reason = "TMDB and TVDB ids")]
async fn fetch_request_poster(
    metadata: &dyn MetadataLookup,
    library: &Library,
    media_type: RequestMediaType,
    tmdb_id: Option<i32>,
    tvdb_id: Option<i32>,
) -> Option<String> {
    let reference = match (tmdb_id, tvdb_id, media_type) {
        (Some(tmdb), _, _) => Ref::tmdb(i64::from(tmdb)),
        (None, Some(tvdb), RequestMediaType::TvShow) => Ref::tvdb(i64::from(tvdb)),
        _ => return None,
    };
    let kind = match media_type {
        RequestMediaType::Movie => MediaKind::Movie,
        RequestMediaType::TvShow => MediaKind::TvShow,
    };
    let resolved = resolve_attrs(
        metadata,
        library,
        Some(reference),
        kind,
        &ResolveOptions {
            library_path_id: None,
            fetch_episodes: false,
            lookup_franchise: false,
        },
    )
    .await
    .ok()?;
    resolved.poster_path()
}

#[allow(clippy::similar_names, reason = "TMDB and TVDB ids")]
fn provider_id_condition(tmdb_id: Option<i32>, tvdb_id: Option<i32>) -> Option<Condition> {
    let mut cond = Condition::any();
    let mut any = false;
    if let Some(tmdb) = tmdb_id {
        cond = cond.add(media_requests::Column::TmdbId.eq(tmdb));
        any = true;
    }
    if let Some(tvdb) = tvdb_id {
        cond = cond.add(media_requests::Column::TvdbId.eq(tvdb));
        any = true;
    }
    any.then_some(cond)
}

/// Minimum age for a content rating (`Mydia.Media.ContentRating.min_age/1`).
fn min_age(rating: Option<&str>) -> Option<i32> {
    let raw = rating?;
    let normalized = raw.trim().to_uppercase();
    if normalized.is_empty() {
        return None;
    }
    match normalized.as_str() {
        "G" | "TV-Y" | "TV-G" | "U" => Some(0),
        "TV-Y7" => Some(7),
        "PG" | "TV-PG" => Some(8),
        "12" | "12A" | "PG12" | "PG-12" => Some(12),
        "PG-13" | "13+" => Some(13),
        "TV-14" => Some(14),
        "15" | "R15+" | "R-15" | "MA15+" | "M" => Some(15),
        "16+" => Some(16),
        "R" | "TV-MA" | "17+" => Some(17),
        "NC-17" | "18" | "R18" | "18+" | "R18+" | "R-18" => Some(18),
        other => {
            let age = other.parse::<i32>().ok()?;
            (0..=21).contains(&age).then_some(age)
        }
    }
}

fn content_rating_age(metadata_json: Option<&str>) -> Option<i32> {
    let value: Value = metadata_json.and_then(|raw| serde_json::from_str(raw).ok())?;
    min_age(value.get("content_rating").and_then(Value::as_str))
}

/// `Media.writable?/2` over a resolved category and rating age.
fn writable(
    restrictions: &mydia_core::auth::Restrictions,
    category: &str,
    age: Option<i32>,
) -> bool {
    let category_ok = restrictions
        .allowed_categories
        .as_ref()
        .is_none_or(|allowed| allowed.is_empty() || allowed.iter().any(|a| a == category));
    let age_ok = restrictions
        .max_content_age
        .is_none_or(|max| age.is_some_and(|a| a <= max));
    category_ok && age_ok
}

fn clean_opt(value: Option<String>) -> Option<String> {
    value.and_then(|s| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    })
}

fn base_event_metadata(view: &MediaRequestView) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("title".to_owned(), Value::String(view.title.clone()));
    if let Some(year) = view.year {
        map.insert("year".to_owned(), Value::Number(year.into()));
    }
    map.insert(
        "media_type".to_owned(),
        Value::String(view.media_type.as_str().to_owned()),
    );
    if let Some(tmdb) = view.tmdb_id {
        map.insert("tmdb_id".to_owned(), Value::Number(tmdb.into()));
    }
    map
}

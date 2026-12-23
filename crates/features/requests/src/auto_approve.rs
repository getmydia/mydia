//! `library`'s [`RequestAutoApprover`] hook: approves the pending media
//! requests that match a title the library just added
//! (`MediaRequests.auto_approve_matching_requests/2`, called from
//! `Media.create_media_item/3`).

use std::sync::Arc;

use async_trait::async_trait;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_events::EventBus;
use mydia_library::hooks::RequestAutoApprover;
use uuid::Uuid;

use crate::service::{RequestMediaType, RequestsService};

/// Approves matching pending requests through [`RequestsService`].
#[derive(Clone)]
pub struct LibraryRequestAutoApprover {
    db: Db,
    clock: Arc<dyn Clock>,
    events: EventBus,
}

impl LibraryRequestAutoApprover {
    pub fn new(db: Db, clock: Arc<dyn Clock>, events: EventBus) -> Self {
        Self { db, clock, events }
    }
}

#[async_trait]
impl RequestAutoApprover for LibraryRequestAutoApprover {
    #[expect(
        clippy::similar_names,
        reason = "TMDB and TVDB provider ids are distinct"
    )]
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

    /// `Deletion.in_use?/2`'s requests query.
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

    #[expect(
        clippy::similar_names,
        reason = "TMDB and TVDB provider ids are distinct"
    )]
    async fn auto_approve_in(
        &self,
        txn: &sea_orm::DatabaseTransaction,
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

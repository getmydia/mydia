//! The `System` service: the system slice's public API for other slices.

use std::sync::Arc;

use mydia_core::clock::Clock;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::{Db, DbError};

/// Errors from the `system` service API.
#[derive(Debug, thiserror::Error)]
pub enum SystemError {
    /// A database statement failed.
    #[error(transparent)]
    Db(#[from] DbError),
    /// The requested record was not found.
    #[error("{0} not found")]
    NotFound(&'static str),
    /// An argument or filter value was invalid.
    #[error("{0}")]
    Invalid(String),
    /// A state transition is not valid for the record's current state.
    #[error("{0}")]
    Conflict(String),
}

impl From<sea_orm::DbErr> for SystemError {
    fn from(err: sea_orm::DbErr) -> Self {
        SystemError::Db(DbError::Query(err))
    }
}

impl Classify for SystemError {
    fn kind(&self) -> ErrorKind {
        match self {
            SystemError::Db(err) => err.kind(),
            SystemError::NotFound(_) => ErrorKind::NotFound,
            SystemError::Invalid(_) => ErrorKind::Invalid,
            SystemError::Conflict(_) => ErrorKind::Conflict,
        }
    }
}

/// The system service. Cheap to clone; handlers build it per request.
#[derive(Clone)]
pub struct System {
    pub(crate) db: Db,
    pub(crate) clock: Arc<dyn Clock>,
}

impl System {
    pub fn new(db: Db, clock: Arc<dyn Clock>) -> Self {
        Self { db, clock }
    }
}

impl System {
    /// When an activity entry of one of `types` was last recorded (Elixir
    /// `SmartSpace.last_run_at/0`'s `max(inserted_at)`), or `None`.
    pub async fn last_event_at(
        &self,
        types: &[&str],
    ) -> Result<Option<chrono::DateTime<chrono::Utc>>, SystemError> {
        use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _};

        use crate::entities::events;

        let row = events::Entity::find()
            .filter(events::Column::Type.is_in(types.iter().copied()))
            .order_by_desc(events::Column::InsertedAt)
            .one(self.db.conn())
            .await?;
        Ok(row.map(|r| r.inserted_at.get()))
    }

    /// The newest entries of one type a system actor recorded, newest first
    /// (`Events.list_events/1` with `type`, `actor_type: :system` and
    /// `actor_id`). Unlike the feed it also reads the types the feed hides.
    pub async fn system_actor_events(
        &self,
        kind: &str,
        actor_id: &str,
        limit: u64,
    ) -> Result<Vec<crate::ActivityView>, SystemError> {
        use sea_orm::{
            ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _,
        };

        use crate::entities::events;

        let rows = events::Entity::find()
            .filter(events::Column::Type.eq(kind))
            .filter(events::Column::ActorType.eq("system"))
            .filter(events::Column::ActorId.eq(actor_id))
            .order_by_desc(events::Column::InsertedAt)
            .order_by_desc(events::Column::Id)
            .limit(limit)
            .all(self.db.conn())
            .await?;
        Ok(rows.into_iter().map(crate::ActivityView::from).collect())
    }

    /// Deletes activity events older than `days` days (`Mydia.Events.delete_old_events/1`).
    pub async fn delete_old_events(&self, days: i64) -> Result<u64, SystemError> {
        use chrono::TimeDelta;
        use mydia_db::dialect;
        use mydia_db::types::UtcSeconds;
        use sea_orm::sea_query::ExprTrait as _;
        use sea_orm::{EntityTrait as _, QueryFilter as _, sea_query::Expr};

        use crate::entities::events;

        let cutoff = self.clock.now() - TimeDelta::days(days.clamp(1, i64::MAX));
        let backend = self.db.backend();
        let res = events::Entity::delete_many()
            .filter(
                dialect::comparable_timestamp(backend, Expr::col(events::Column::InsertedAt)).lt(
                    dialect::comparable_timestamp(backend, Expr::val(UtcSeconds::new(cutoff))),
                ),
            )
            .exec(self.db.conn())
            .await?;
        Ok(res.rows_affected)
    }
}

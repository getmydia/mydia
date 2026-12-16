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

//! The jobs kernel's error type.

use mydia_core::error::{Classify, ErrorKind};
use mydia_db::DbError;
use sea_orm::DbErr;

/// Errors raised by `mydia-jobs`.
#[derive(Debug, thiserror::Error)]
pub enum JobsError {
    #[error(transparent)]
    Db(#[from] DbError),
    /// A cron expression that does not parse (Oban's message).
    #[error("invalid cron expression {expr:?}: {message}")]
    Cron { expr: String, message: String },
    /// A cron entry names a worker no feature registered.
    #[error("cron entry {expr:?} names {worker}, which no feature registers")]
    CronWorker { expr: String, worker: String },
    /// Two registrations of one worker name.
    #[error("worker {0} is registered twice")]
    DuplicateWorker(String),
    /// `start` on an engine that is already running.
    #[error("the job engine is already running")]
    AlreadyStarted,
}

impl From<DbErr> for JobsError {
    fn from(err: DbErr) -> Self {
        JobsError::Db(DbError::Query(err))
    }
}

/// Lets a caller's [`mydia_db::Db::write_txn`] closure use `?` on
/// [`crate::Jobs::insert_in`].
impl From<JobsError> for DbError {
    fn from(err: JobsError) -> Self {
        match err {
            JobsError::Db(err) => err,
            other => DbError::Query(DbErr::Custom(other.to_string())),
        }
    }
}

impl Classify for JobsError {
    fn kind(&self) -> ErrorKind {
        match self {
            JobsError::Db(err) => err.kind(),
            JobsError::Cron { .. } | JobsError::CronWorker { .. } => ErrorKind::Invalid,
            JobsError::DuplicateWorker(_) | JobsError::AlreadyStarted => ErrorKind::Internal,
        }
    }
}

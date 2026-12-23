//! Write transactions.

use futures_core::future::BoxFuture;
use sea_orm::{DatabaseTransaction, SqliteTransactionMode, TransactionOptions, TransactionTrait};

use crate::{Backend, Db, DbError};

impl Db {
    /// Runs `f` inside a write transaction: commits when it returns `Ok`,
    /// rolls back when it returns `Err` (the closure's error is returned; a
    /// failing `ROLLBACK` is not reported over it).
    ///
    /// # `BEGIN IMMEDIATE`
    ///
    /// On SQLite the transaction is opened with `BEGIN IMMEDIATE`, so the
    /// write lock is taken at `BEGIN` and concurrent writers queue on
    /// `busy_timeout` instead of failing with `SQLITE_BUSY` when a deferred
    /// read transaction tries to upgrade (mydia issue #283). The mechanism is
    /// SeaORM's own: [`TransactionTrait::begin_with_options`] with
    /// [`SqliteTransactionMode::Immediate`], which hands the statement to
    /// sqlx's `TransactionManager::begin` on the pool connection that the
    /// returned [`DatabaseTransaction`] owns. Postgres ignores the mode and
    /// issues a plain `BEGIN`.
    ///
    /// The pooled connection belongs to the [`DatabaseTransaction`] until it
    /// is committed, rolled back or dropped, so it is never handed to another
    /// caller mid-transaction. If `f` panics (or the future is cancelled) the
    /// transaction is dropped, which queues a `ROLLBACK` that sqlx runs on
    /// that connection before it is reused.
    pub async fn write_txn<T, F>(&self, f: F) -> Result<T, DbError>
    where
        F: for<'c> FnOnce(&'c DatabaseTransaction) -> BoxFuture<'c, Result<T, DbError>> + Send,
        T: Send,
    {
        let options = TransactionOptions {
            sqlite_transaction_mode: (self.backend() == Backend::Sqlite)
                .then_some(SqliteTransactionMode::Immediate),
            ..TransactionOptions::default()
        };
        let txn = self.conn().begin_with_options(options).await?;
        match f(&txn).await {
            Ok(value) => {
                txn.commit().await?;
                Ok(value)
            }
            Err(err) => {
                // The closure's error is the one worth reporting; a failed
                // ROLLBACK leaves the connection to sqlx's drop-time cleanup.
                let _ = txn.rollback().await;
                Err(err)
            }
        }
    }

    /// [`Db::write_txn`] with the caller's own error type: `f` returns
    /// `Result<T, E>` and a begin/commit failure converts into `E` through
    /// `From<DbError>`.
    pub async fn write_txn_with<T, E, F>(&self, f: F) -> Result<T, E>
    where
        E: From<DbError>,
        F: for<'c> FnOnce(&'c DatabaseTransaction) -> BoxFuture<'c, Result<T, E>> + Send,
        T: Send,
    {
        let options = TransactionOptions {
            sqlite_transaction_mode: (self.backend() == Backend::Sqlite)
                .then_some(SqliteTransactionMode::Immediate),
            ..TransactionOptions::default()
        };
        let txn = self
            .conn()
            .begin_with_options(options)
            .await
            .map_err(DbError::from)
            .map_err(E::from)?;
        match f(&txn).await {
            Ok(value) => {
                txn.commit().await.map_err(DbError::from).map_err(E::from)?;
                Ok(value)
            }
            Err(err) => {
                let _ = txn.rollback().await;
                Err(err)
            }
        }
    }
}

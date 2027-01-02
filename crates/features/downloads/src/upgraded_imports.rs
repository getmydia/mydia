//! Imports from before the upgrade to 1.0, which Remove After Import treats as
//! 0.21 did.
//!
//! 0.21 kept an imported torrent without a seeding limit in qBittorrent,
//! Transmission and the built-in client even with the switch on. 1.0 removes
//! it, with its files, right after the import. People who upgrade may count on
//! the torrents they already have, and removed files cannot be brought back, so
//! the new rule is only for imports made since.
//!
//! The migration changes nothing. Its ledger row says when this database first
//! started with a version that has it, and every import up to then is from
//! before. Those of the 1.0 betas are among them, because the early betas kept
//! such torrents too and a row does not say which version imported it.

use chrono::{DateTime, Utc};
use mydia_db::{DbError, Migration, migration_applied_at};
use sea_orm::DbErr;
use sea_orm_migration::{MigrationName, MigrationTrait, SchemaManager};

use crate::entities::downloads;
use crate::service::Downloads;

const MIGRATION: &str = "20270101200000_keep_imports_from_before_1_0";

pub fn migrations() -> Vec<Migration> {
    vec![Migration {
        name: MIGRATION.to_owned(),
        migration: Box::new(KeepEarlierImports),
    }]
}

struct KeepEarlierImports;

impl MigrationName for KeepEarlierImports {
    fn name(&self) -> &'static str {
        "keep_imports_from_before_1_0"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for KeepEarlierImports {
    async fn up(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Ok(())
    }
}

impl Downloads {
    /// Whether `download` was imported before this database came to 1.0.
    pub(crate) async fn imported_before_upgrade(
        &self,
        download: &downloads::Model,
    ) -> Result<bool, DbError> {
        let upgraded_at = migration_applied_at(&self.db, MIGRATION).await?;
        let imported_at = download.imported_at.as_ref().map(|at| at.get());
        Ok(is_before(imported_at, upgraded_at))
    }
}

fn is_before(imported_at: Option<DateTime<Utc>>, upgraded_at: Option<DateTime<Utc>>) -> bool {
    matches!((imported_at, upgraded_at), (Some(imported), Some(upgraded)) if imported <= upgraded)
}

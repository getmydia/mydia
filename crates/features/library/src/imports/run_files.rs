//! What an import run added on its own: the summary the import page shows once
//! an unattended run is over. The Elixir server had none.

use std::collections::HashMap;

use mydia_core::auth::Principal;
use mydia_db::Migration;
use mydia_db::types::DbUuid;
use sea_orm::{
    ColumnTrait as _, ConnectionTrait as _, DatabaseTransaction, DbBackend, DbErr,
    EntityTrait as _, JoinType, QueryFilter as _, QuerySelect as _, RelationDef, Set,
};
use sea_orm_migration::{MigrationName, MigrationTrait, SchemaManager};
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::{episodes, import_run_files, media_files, media_items};
use crate::{Library, LibraryError, scope};

const ID_CHUNK: usize = 500;
const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 200;

pub fn migrations() -> Vec<Migration> {
    vec![Migration {
        name: "20261228220000_create_import_run_files".to_owned(),
        migration: Box::new(CreateImportRunFiles),
    }]
}

struct CreateImportRunFiles;

impl MigrationName for CreateImportRunFiles {
    fn name(&self) -> &'static str {
        "create_import_run_files"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for CreateImportRunFiles {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        let id = match conn.get_database_backend() {
            DbBackend::Postgres => "uuid",
            _ => "TEXT",
        };
        conn.execute_unprepared(&format!(
            r#"CREATE TABLE "import_run_files" (
                "media_file_id" {id} PRIMARY KEY NOT NULL
                    REFERENCES "media_files"("id") ON DELETE CASCADE,
                "import_run_id" {id} NOT NULL
                    REFERENCES "import_runs"("id") ON DELETE CASCADE)"#
        ))
        .await?;
        conn.execute_unprepared(
            r#"CREATE INDEX "import_run_files_import_run_id_index" ON "import_run_files" ("import_run_id")"#,
        )
        .await?;
        Ok(())
    }
}

/// Remembers, in the transaction that adds them, that `run_id` added `files`.
pub(super) async fn record(
    txn: &DatabaseTransaction,
    run_id: Uuid,
    files: &[Uuid],
) -> Result<(), DbErr> {
    let rows = files.iter().map(|file| import_run_files::ActiveModel {
        media_file_id: Set(DbUuid(*file)),
        import_run_id: Set(DbUuid(run_id)),
    });
    import_run_files::Entity::insert_many(rows)
        .exec_without_returning(txn)
        .await?;
    Ok(())
}

/// A movie or show an import run added files to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryImportedTitle)]
pub struct ImportedTitle {
    pub media_item_id: Uuid,
    /// `movie` or `tv_show`.
    pub media_type: String,
    pub title: String,
    pub year: Option<i32>,
    /// Files this run added to it that are still in the library.
    pub files: u64,
}

/// A page of the titles an import run added files to, by title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryImportedTitles)]
pub struct ImportedTitles {
    pub titles: Vec<ImportedTitle>,
    /// Titles on every page.
    pub total: usize,
}

impl Library {
    /// The titles import run `run_id` added files to on its own, as they are
    /// now: a file matched again since counts for its new title, and one that
    /// was removed counts for none. Titles `p` may not see are left out.
    pub async fn import_run_titles(
        &self,
        p: &Principal,
        run_id: Uuid,
        offset: usize,
        limit: Option<usize>,
    ) -> Result<ImportedTitles, LibraryError> {
        self.get_import_run(p, run_id).await?;
        let mut files: HashMap<DbUuid, u64> = HashMap::new();
        for (item, count) in self.import_run_file_counts(run_id).await? {
            *files.entry(item).or_default() += u64::try_from(count).unwrap_or(0);
        }
        let ids: Vec<DbUuid> = files.keys().copied().collect();
        let mut titles = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(ID_CHUNK) {
            let query = media_items::Entity::find()
                .select_only()
                .column(media_items::Column::Id)
                .column(media_items::Column::Type)
                .column(media_items::Column::Title)
                .column(media_items::Column::Year)
                .filter(media_items::Column::Id.is_in(chunk.iter().copied()));
            let rows: Vec<(DbUuid, String, String, Option<i32>)> = scope::restrict(query, p)
                .into_tuple()
                .all(self.db.conn())
                .await?;
            titles.extend(
                rows.into_iter()
                    .map(|(id, media_type, title, year)| ImportedTitle {
                        media_item_id: id.0,
                        media_type,
                        title,
                        year,
                        files: files.get(&id).copied().unwrap_or(0),
                    }),
            );
        }
        titles.sort_by_cached_key(|t| (t.title.to_lowercase(), t.year, t.media_item_id));
        let total = titles.len();
        let limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
        Ok(ImportedTitles {
            titles: titles.into_iter().skip(offset).take(limit).collect(),
            total,
        })
    }

    /// The run's files per movie, then per show through their episode.
    async fn import_run_file_counts(
        &self,
        run_id: Uuid,
    ) -> Result<Vec<(DbUuid, i64)>, LibraryError> {
        let file: RelationDef = import_run_files::Entity::belongs_to(media_files::Entity)
            .from(import_run_files::Column::MediaFileId)
            .to(media_files::Column::Id)
            .into();
        let episode: RelationDef = media_files::Entity::belongs_to(episodes::Entity)
            .from(media_files::Column::EpisodeId)
            .to(episodes::Column::Id)
            .into();
        let run_files = import_run_files::Entity::find()
            .select_only()
            .join(JoinType::InnerJoin, file)
            .filter(import_run_files::Column::ImportRunId.eq(DbUuid(run_id)));
        let mut counts: Vec<(DbUuid, i64)> = run_files
            .clone()
            .column(media_files::Column::MediaItemId)
            .column_as(import_run_files::Column::MediaFileId.count(), "files")
            .filter(media_files::Column::MediaItemId.is_not_null())
            .group_by(media_files::Column::MediaItemId)
            .into_tuple()
            .all(self.db.conn())
            .await?;
        counts.extend(
            run_files
                .join(JoinType::InnerJoin, episode)
                .column(episodes::Column::MediaItemId)
                .column_as(import_run_files::Column::MediaFileId.count(), "files")
                .filter(media_files::Column::MediaItemId.is_null())
                .group_by(episodes::Column::MediaItemId)
                .into_tuple::<(DbUuid, i64)>()
                .all(self.db.conn())
                .await?,
        );
        Ok(counts)
    }
}

//! The library gauges of `GET /metrics`
//! (`Mydia.Metrics.Measurements.library/0`).

use std::collections::BTreeMap;
use std::sync::Arc;

use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_db::types::DbDate;
use mydia_system::hooks::{LibraryMetrics, LibraryMetricsSource};
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _};
use sea_orm::{
    ColumnTrait as _, DbErr, EntityTrait as _, JoinType, PaginatorTrait as _, QueryFilter as _,
    QuerySelect as _, QueryTrait as _, RelationDef,
};

use crate::entities::{episodes, media_file_episodes, media_files, media_items};

/// Counts the whole library: no viewer, so no restrictions apply.
pub(crate) struct LibraryGauges {
    pub(crate) db: Db,
    pub(crate) clock: Arc<dyn Clock>,
}

impl LibraryGauges {
    async fn items(&self, kind: &str) -> Result<u64, DbErr> {
        media_items::Entity::find()
            .filter(media_items::Column::Type.eq(kind))
            .count(self.db.conn())
            .await
    }

    /// `Media.episode_state_counts/0`: an episode with a file (linked, not
    /// trashed, not an extra) is downloaded, else its air date decides.
    async fn episodes(&self) -> Result<BTreeMap<(String, bool), u64>, DbErr> {
        let today = DbDate(self.clock.now().date_naive());
        let to_file: RelationDef = media_file_episodes::Entity::belongs_to(media_files::Entity)
            .from(media_file_episodes::Column::MediaFileId)
            .to(media_files::Column::Id)
            .into();
        let downloaded = media_file_episodes::Entity::find()
            .select_only()
            .column(media_file_episodes::Column::EpisodeId)
            .join(JoinType::InnerJoin, to_file)
            .filter(media_files::Column::TrashedAt.is_null())
            .filter(media_files::Column::ExtraKind.is_null())
            .into_query();
        let state = Expr::case(
            episodes::Column::Id.in_subquery(downloaded),
            Expr::cust("'downloaded'"),
        )
        .case(episodes::Column::AirDate.is_null(), Expr::cust("'tba'"))
        .case(
            episodes::Column::AirDate.gt(today),
            Expr::cust("'upcoming'"),
        )
        .finally(Expr::cust("'missing'"));
        let rows: Vec<(String, Option<bool>, i64)> = episodes::Entity::find()
            .select_only()
            .column_as(Expr::Case(Box::new(state)), "episode_state")
            .column(episodes::Column::Monitored)
            .column_as(episodes::Column::Id.count(), "episode_count")
            .group_by(Expr::col(Alias::new("episode_state")))
            .group_by(episodes::Column::Monitored)
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let mut counts = BTreeMap::new();
        for (state, monitored, count) in rows {
            *counts
                .entry((state, monitored.unwrap_or(false)))
                .or_default() += u64::try_from(count).unwrap_or(0);
        }
        Ok(counts)
    }

    /// `Library.media_file_count/0` and `total_storage_bytes/0`.
    async fn files(&self) -> Result<(u64, u64), DbErr> {
        // Postgres sums a bigint as a numeric.
        let size = media_files::Column::Size
            .sum()
            .cast_as(Alias::new("bigint"));
        let row: Option<(i64, Option<i64>)> = media_files::Entity::find()
            .select_only()
            .column_as(media_files::Column::Id.count(), "file_count")
            .column_as(size, "total_size")
            .filter(media_files::Column::TrashedAt.is_null())
            .into_tuple()
            .one(self.db.conn())
            .await?;
        let (files, size) = row.unwrap_or_default();
        Ok((
            u64::try_from(files).unwrap_or(0),
            u64::try_from(size.unwrap_or(0)).unwrap_or(0),
        ))
    }

    async fn gather(&self) -> Result<LibraryMetrics, DbErr> {
        let (media_files, size_bytes) = self.files().await?;
        Ok(LibraryMetrics {
            movies: self.items("movie").await?,
            tv_shows: self.items("tv_show").await?,
            episodes: self.episodes().await?,
            media_files,
            size_bytes,
        })
    }
}

#[async_trait::async_trait]
impl LibraryMetricsSource for LibraryGauges {
    async fn library_metrics(&self) -> Result<LibraryMetrics, String> {
        self.gather().await.map_err(|error| error.to_string())
    }
}

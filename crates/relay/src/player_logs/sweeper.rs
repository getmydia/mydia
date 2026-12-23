//! `MetadataRelay.PlayerLogs.sweep/1` and `PlayerLogs.Sweeper`: the hourly
//! retention pass.

use std::collections::HashSet;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, SubsecRound as _, Utc};
use mydia_db::types::UtcSeconds;
use sea_orm::ExprTrait as _;
use sea_orm::sea_query::{Expr, Query as SqlQuery};
use sea_orm::{
    ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _,
};

use super::PlayerLogs;
use crate::AppState;
use crate::db::entities::{player_log_chunks as chunks, player_log_devices, player_log_reports};
use crate::jobs::Jobs;

/// `player_logs.sweep_interval_ms` (prod and dev; test never sweeps).
pub const SWEEP_INTERVAL: Duration = Duration::from_hours(1);
const STREAM_RETENTION_SECONDS: i64 = 14 * 86_400;
const REPORT_RETENTION_SECONDS: i64 = 90 * 86_400;
const DEVICE_RETENTION_SECONDS: i64 = 90 * 86_400;
const ORPHAN_AGE_SECONDS: i64 = 3_600;
const SWEEP_BATCH: u64 = 500;
/// A drain loop stops here even if a batch keeps coming back full, so one
/// pathological sweep cannot run forever; the rest finishes next hour.
const DRAIN_CEILING: u32 = 200;

/// Registers `job:player_logs_sweeper`: `PlayerLogs.sweep` every hour, a
/// failed run logged.
pub fn register_jobs(state: &AppState, jobs: &mut Jobs) {
    let state = state.clone();
    jobs.spawn_periodic("player_logs_sweeper", SWEEP_INTERVAL, move || {
        let logs = PlayerLogs::from_state(&state);
        Box::pin(async move {
            if let Err(error) = logs.sweep(logs.clock.now()).await {
                tracing::error!("[PlayerLogs] Sweep failed: {error}");
            }
        })
    });
}

fn ago(now: DateTime<Utc>, seconds: i64) -> UtcSeconds {
    UtcSeconds::new((now - ChronoDuration::seconds(seconds)).trunc_subsecs(0))
}

impl PlayerLogs {
    /// `PlayerLogs.sweep/1`: expired stream chunks, expired reports with their
    /// chunks, idle devices with nothing left, orphaned files, then the disk
    /// cap. Files go before rows, so a crash in between leaves an orphan row
    /// the raw endpoint skips rather than an orphan file nothing will find.
    pub async fn sweep(&self, now: DateTime<Utc>) -> Result<(), sea_orm::DbErr> {
        let cutoff = ago(now, STREAM_RETENTION_SECONDS);
        self.drain_batches("expired stream chunks", || async {
            chunks::Entity::find()
                .filter(chunks::Column::Kind.eq("stream"))
                .filter(chunks::Column::InsertedAt.lt(cutoff))
                .order_by_asc(chunks::Column::Id)
                .limit(SWEEP_BATCH)
                .all(self.db.conn())
                .await
        })
        .await?;
        self.expire_reports(now).await?;
        self.delete_idle_devices(now).await?;
        self.remove_orphans(now).await?;
        self.enforce_cap().await;
        Ok(())
    }

    /// Fetches and deletes one bounded batch at a time until a batch comes
    /// back short, at most `DRAIN_CEILING` batches.
    async fn drain_batches<F, Fut>(&self, label: &str, fetch: F) -> Result<(), sea_orm::DbErr>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<Vec<chunks::Model>, sea_orm::DbErr>>,
    {
        for _ in 0..DRAIN_CEILING {
            let batch = fetch().await?;
            self.delete_chunks(&batch).await?;
            if batch.len() as u64 != SWEEP_BATCH {
                return Ok(());
            }
        }
        tracing::warn!(
            "[PlayerLogs] {label}: hit the {DRAIN_CEILING}-batch drain ceiling, \
             continuing on the next sweep"
        );
        Ok(())
    }

    async fn expire_reports(&self, now: DateTime<Utc>) -> Result<(), sea_orm::DbErr> {
        let codes: Vec<String> = player_log_reports::Entity::find()
            .filter(player_log_reports::Column::InsertedAt.lt(ago(now, REPORT_RETENTION_SECONDS)))
            .limit(SWEEP_BATCH)
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(|report| report.code)
            .collect();
        if codes.is_empty() {
            return Ok(());
        }
        self.drain_batches("expired report chunks", || async {
            chunks::Entity::find()
                .filter(chunks::Column::ReportCode.is_in(codes.clone()))
                .limit(SWEEP_BATCH)
                .all(self.db.conn())
                .await
        })
        .await?;
        let remaining: HashSet<String> = chunks::Entity::find()
            .filter(chunks::Column::ReportCode.is_in(codes.clone()))
            .select_only()
            .column(chunks::Column::ReportCode)
            .distinct()
            .into_tuple::<Option<String>>()
            .all(self.db.conn())
            .await?
            .into_iter()
            .flatten()
            .collect();
        let finished: Vec<String> = codes
            .into_iter()
            .filter(|code| !remaining.contains(code))
            .collect();
        if !finished.is_empty() {
            player_log_reports::Entity::delete_many()
                .filter(player_log_reports::Column::Code.is_in(finished))
                .exec(self.db.conn())
                .await?;
        }
        Ok(())
    }

    async fn delete_idle_devices(&self, now: DateTime<Utc>) -> Result<(), sea_orm::DbErr> {
        let has_chunks = SqlQuery::select()
            .expr(Expr::val(1))
            .from(chunks::Entity)
            .and_where(
                Expr::col((chunks::Entity, chunks::Column::DeviceId)).equals((
                    player_log_devices::Entity,
                    player_log_devices::Column::DeviceId,
                )),
            )
            .to_owned();
        player_log_devices::Entity::delete_many()
            .filter(player_log_devices::Column::LastSeenAt.lt(ago(now, DEVICE_RETENTION_SECONDS)))
            .filter(Expr::exists(has_chunks).not())
            .exec(self.db.conn())
            .await?;
        Ok(())
    }

    /// Deletes files (and stale `.tmp` files) an hour old that no index row
    /// names, at most `SWEEP_BATCH` per sweep.
    async fn remove_orphans(&self, now: DateTime<Utc>) -> Result<(), sea_orm::DbErr> {
        let known: HashSet<String> = chunks::Entity::find()
            .select_only()
            .column(chunks::Column::Path)
            .into_tuple::<String>()
            .all(self.db.conn())
            .await?
            .into_iter()
            .collect();
        let store = self.store.clone();
        let cutoff = now.timestamp() - ORPHAN_AGE_SECONDS;
        let _ = tokio::task::spawn_blocking(move || {
            let orphans = store
                .files_older_than(cutoff)
                .into_iter()
                .filter(|path| !known.contains(path))
                .take(usize::try_from(SWEEP_BATCH).unwrap_or(usize::MAX));
            for path in orphans {
                store.delete(&path);
            }
        })
        .await;
        Ok(())
    }
}

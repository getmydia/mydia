//! `MetadataRelay.PlayerLogs`: logs uploaded by Mydia players.
//!
//! A player sends batches while its user shares logs, and one report on
//! demand. Each batch becomes a gzipped NDJSON file under `PLAYER_LOGS_DIR`
//! ([`store`]) and a row in `player_log_chunks`; log lines are never rows.
//! `POST /player-logs` ([`handler`]) writes here; `GET /logs/raw` and the
//! `/logs` dashboard read.

pub mod handler;
pub mod ingest;
pub mod query;
pub mod report_budget;
pub mod store;
pub mod sweeper;

use std::sync::Arc;

use axum::Router;
use axum::routing::post;
use chrono::{DateTime, Duration, NaiveDate, SubsecRound as _, Utc};
use mydia_core::clock::Clock;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::Db;
use mydia_db::types::{DbDate, UtcSeconds};
use sea_orm::sea_query::{Expr, Func, OnConflict};
use sea_orm::{
    ActiveValue::{NotSet, Set},
    ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _,
};

use crate::AppState;
use crate::db::entities::{player_log_chunks, player_log_devices, player_log_reports};
use crate::pairing::json_string;

pub use ingest::{Batch, Meta, Record};
pub use report_budget::ReportBudget;
pub use store::Store;

/// The daily per-device quota, in decompressed bytes.
pub const DAILY_QUOTA_BYTES: i64 = 50 * 1024 * 1024;
/// How long after its creation a report accepts follow-up batches.
pub const REPORT_FOLLOW_UP_SECONDS: i64 = 600;
const CODE_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const EVICT_BATCH: u64 = 200;
const QUOTA_CHARGE_ATTEMPTS: u32 = 5;

/// `POST /player-logs`.
pub fn routes() -> Router<AppState> {
    Router::new().route("/player-logs", post(handler::post_player_logs))
}

/// What a stored batch became.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ingested {
    Stream,
    Report(String),
}

/// Why `ingest` refused or failed a batch.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IngestError {
    /// The device's daily quota is spent; retry after this many seconds.
    #[error("daily log quota reached")]
    QuotaExceeded(u64),
    #[error("unknown or expired report code")]
    UnknownReport,
    /// The batch could not be stored; the detail is for the log.
    #[error("could not store the logs: {0}")]
    Storage(String),
}

impl Classify for IngestError {
    fn kind(&self) -> ErrorKind {
        match self {
            IngestError::QuotaExceeded(_) => ErrorKind::Unavailable,
            IngestError::UnknownReport => ErrorKind::Invalid,
            IngestError::Storage(_) => ErrorKind::Internal,
        }
    }
}

fn storage(error: impl std::fmt::Display) -> IngestError {
    IngestError::Storage(error.to_string())
}

/// `PlayerLogs.seconds_until_midnight/1`: seconds from `now` (whole seconds)
/// to the next UTC midnight, at least 1.
pub fn seconds_until_midnight(now: DateTime<Utc>) -> u64 {
    let now = now.trunc_subsecs(0);
    let midnight = (now.date_naive() + Duration::days(1))
        .and_hms_opt(0, 0, 0)
        .map_or(now, |m| m.and_utc());
    u64::try_from((midnight - now).num_seconds())
        .unwrap_or(0)
        .max(1)
}

/// `PlayerLogs.new_report_code/0`: `LOG-` and six characters of the code
/// alphabet.
pub fn new_report_code() -> String {
    let bytes: [u8; 6] = rand::random();
    let suffix: String = bytes
        .iter()
        .map(|b| char::from(CODE_ALPHABET[usize::from(b % 32)]))
        .collect();
    format!("LOG-{suffix}")
}

/// The player-log context: database, files and the disk cap.
#[derive(Clone)]
pub struct PlayerLogs {
    db: Db,
    store: Store,
    max_bytes: u64,
    clock: Arc<dyn Clock>,
}

impl PlayerLogs {
    pub fn new(db: Db, store: Store, max_bytes: u64, clock: Arc<dyn Clock>) -> PlayerLogs {
        PlayerLogs {
            db,
            store,
            max_bytes,
            clock,
        }
    }

    /// The context as `state` configures it.
    pub fn from_state(state: &AppState) -> PlayerLogs {
        PlayerLogs::new(
            state.db.clone(),
            Store::from_config(&state.config),
            state.config.player_logs_max_bytes,
            Arc::clone(&state.clock),
        )
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// `PlayerLogs.ingest/2`: charges the device's daily quota, resolves or
    /// creates its report, writes the file, indexes it and applies the disk
    /// cap. A batch that fails after the charge is refunded.
    pub async fn ingest(&self, batch: &Batch, now: DateTime<Utc>) -> Result<Ingested, IngestError> {
        let now = now.trunc_subsecs(0);
        let size = i64::try_from(batch.size).unwrap_or(i64::MAX);
        self.charge_quota(&batch.meta, size, now).await?;
        match self.resolve_and_store(batch, now).await {
            Ok(result) => {
                self.enforce_cap().await;
                Ok(result)
            }
            Err(error) => {
                self.refund_quota(&batch.meta, size, now).await;
                Err(error)
            }
        }
    }

    async fn resolve_and_store(
        &self,
        batch: &Batch,
        now: DateTime<Utc>,
    ) -> Result<Ingested, IngestError> {
        let code = self.resolve_report(&batch.meta, now).await?;
        self.store_chunk(batch, code.as_deref(), now).await?;
        Ok(code.map_or(Ingested::Stream, Ingested::Report))
    }

    /// `PlayerLogs.chunks_for_report/1`, oldest first.
    pub async fn chunks_for_report(
        &self,
        code: &str,
    ) -> Result<Vec<player_log_chunks::Model>, sea_orm::DbErr> {
        player_log_chunks::Entity::find()
            .filter(player_log_chunks::Column::ReportCode.eq(code))
            .order_by_asc(player_log_chunks::Column::FirstT)
            .order_by_asc(player_log_chunks::Column::Id)
            .all(self.db.conn())
            .await
    }

    /// `PlayerLogs.get_device/1`.
    pub async fn get_device(
        &self,
        device_id: &str,
    ) -> Result<Option<player_log_devices::Model>, sea_orm::DbErr> {
        player_log_devices::Entity::find_by_id(device_id.to_owned())
            .one(self.db.conn())
            .await
    }

    /// `PlayerLogs.get_report/1`.
    pub async fn get_report(
        &self,
        code: &str,
    ) -> Result<Option<player_log_reports::Model>, sea_orm::DbErr> {
        player_log_reports::Entity::find_by_id(code.to_owned())
            .one(self.db.conn())
            .await
    }

    /// `PlayerLogs.total_bytes/0`: the compressed size of every stored chunk.
    pub async fn total_bytes(&self) -> Result<i64, sea_orm::DbErr> {
        let sum: Option<Option<i64>> = player_log_chunks::Entity::find()
            .select_only()
            .column_as(player_log_chunks::Column::Bytes.sum(), "total")
            .into_tuple()
            .one(self.db.conn())
            .await?;
        Ok(sum.flatten().unwrap_or(0))
    }

    /// `PlayerLogs.enforce_cap/0`: past `PLAYER_LOGS_MAX_BYTES`, deletes the
    /// oldest stream chunks, then the oldest report chunks, until the total
    /// is under 90% of it. Errors are logged.
    pub async fn enforce_cap(&self) {
        if let Err(error) = self.try_enforce_cap().await {
            tracing::error!("[PlayerLogs] Could not apply the disk cap: {error}");
        }
    }

    async fn try_enforce_cap(&self) -> Result<(), sea_orm::DbErr> {
        let max = i64::try_from(self.max_bytes).unwrap_or(i64::MAX);
        let total = self.total_bytes().await?;
        if total > max {
            // trunc(max * 0.9)
            #[expect(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                reason = "trunc(max * 0.9) as Elixir computes it"
            )]
            let target = (max as f64 * 0.9) as i64;
            let total = self.evict("stream", total, target).await?;
            self.evict("report", total, target).await?;
        }
        Ok(())
    }

    async fn evict(&self, kind: &str, mut total: i64, target: i64) -> Result<i64, sea_orm::DbErr> {
        while total > target {
            let oldest = player_log_chunks::Entity::find()
                .filter(player_log_chunks::Column::Kind.eq(kind))
                .order_by_asc(player_log_chunks::Column::InsertedAt)
                .order_by_asc(player_log_chunks::Column::Id)
                .limit(EVICT_BATCH)
                .all(self.db.conn())
                .await?;
            let mut victims = Vec::new();
            for chunk in oldest {
                if total <= target {
                    break;
                }
                total -= chunk.bytes;
                victims.push(chunk);
            }
            if victims.is_empty() {
                break;
            }
            self.delete_chunks(&victims).await?;
        }
        Ok(total)
    }

    /// Deletes the chunks' files, then their rows.
    pub async fn delete_chunks(
        &self,
        chunks: &[player_log_chunks::Model],
    ) -> Result<(), sea_orm::DbErr> {
        if chunks.is_empty() {
            return Ok(());
        }
        let store = self.store.clone();
        let paths: Vec<String> = chunks.iter().map(|c| c.path.clone()).collect();
        let _ = tokio::task::spawn_blocking(move || {
            for path in &paths {
                store.delete(path);
            }
        })
        .await;
        let ids: Vec<i64> = chunks.iter().map(|c| c.id).collect();
        player_log_chunks::Entity::delete_many()
            .filter(player_log_chunks::Column::Id.is_in(ids))
            .exec(self.db.conn())
            .await?;
        Ok(())
    }

    // ---- the daily quota ----

    async fn charge_quota(
        &self,
        meta: &Meta,
        size: i64,
        now: DateTime<Utc>,
    ) -> Result<(), IngestError> {
        let today = now.date_naive();
        for _ in 0..QUOTA_CHARGE_ATTEMPTS {
            let device = self.get_device(&meta.device_id).await.map_err(storage)?;
            if device.and_then(|d| d.bytes_day).map(|d| d.0) == Some(today) {
                return self.charge_today(meta, size, today, now).await;
            }
            if size > DAILY_QUOTA_BYTES {
                return Err(IngestError::QuotaExceeded(seconds_until_midnight(now)));
            }
            if self.reset_day(meta, size, today, now).await? {
                return Ok(());
            }
            if self.insert_fresh_device(meta, size, today, now).await? {
                return Ok(());
            }
        }
        tracing::error!(
            "[PlayerLogs] Gave up charging the daily quota after {QUOTA_CHARGE_ATTEMPTS} attempts under contention"
        );
        Err(IngestError::QuotaExceeded(seconds_until_midnight(now)))
    }

    /// The device row is dated today: one guarded `UPDATE` adds the bytes
    /// only if they fit, so zero rows changed means the quota is spent.
    async fn charge_today(
        &self,
        meta: &Meta,
        size: i64,
        today: NaiveDate,
        now: DateTime<Utc>,
    ) -> Result<(), IngestError> {
        use player_log_devices::Column as C;
        use sea_orm::sea_query::ExprTrait as _;
        let result = with_meta_columns(player_log_devices::Entity::update_many(), meta, now)
            .col_expr(C::BytesToday, Expr::col(C::BytesToday).add(size))
            .filter(C::DeviceId.eq(meta.device_id.clone()))
            .filter(C::BytesDay.eq(DbDate(today)))
            .filter(Expr::col(C::BytesToday).add(size).lte(DAILY_QUOTA_BYTES))
            .exec(self.db.conn())
            .await
            .map_err(storage)?;
        if result.rows_affected == 1 {
            Ok(())
        } else {
            Err(IngestError::QuotaExceeded(seconds_until_midnight(now)))
        }
    }

    /// A row dated another day (or none): starts today's count at `size`.
    async fn reset_day(
        &self,
        meta: &Meta,
        size: i64,
        today: NaiveDate,
        now: DateTime<Utc>,
    ) -> Result<bool, IngestError> {
        use player_log_devices::Column as C;
        let result = with_meta_columns(player_log_devices::Entity::update_many(), meta, now)
            .col_expr(C::BytesDay, Expr::value(DbDate(today)))
            .col_expr(C::BytesToday, Expr::value(size))
            .filter(C::DeviceId.eq(meta.device_id.clone()))
            .filter(
                sea_orm::Condition::any()
                    .add(C::BytesDay.is_null())
                    .add(C::BytesDay.ne(DbDate(today))),
            )
            .exec(self.db.conn())
            .await
            .map_err(storage)?;
        Ok(result.rows_affected == 1)
    }

    async fn insert_fresh_device(
        &self,
        meta: &Meta,
        size: i64,
        today: NaiveDate,
        now: DateTime<Utc>,
    ) -> Result<bool, IngestError> {
        let row = player_log_devices::ActiveModel {
            device_id: Set(meta.device_id.clone()),
            name: Set(meta.device_name.clone()),
            platform: Set(meta.platform.clone()),
            os_version: Set(meta.os_version.clone()),
            app_version: Set(meta.app_version.clone()),
            first_seen_at: Set(UtcSeconds::new(now)),
            last_seen_at: Set(UtcSeconds::new(now)),
            bytes_today: Set(size),
            bytes_day: Set(Some(DbDate(today))),
        };
        let inserted = player_log_devices::Entity::insert(row)
            .on_conflict(
                OnConflict::column(player_log_devices::Column::DeviceId)
                    .do_nothing()
                    .to_owned(),
            )
            .exec_without_returning(self.db.conn())
            .await
            .map_err(storage)?;
        Ok(inserted == 1)
    }

    /// Gives back a charge whose batch then failed: floors at zero, and does
    /// nothing once the day has rolled over.
    async fn refund_quota(&self, meta: &Meta, size: i64, now: DateTime<Utc>) {
        use player_log_devices::Column as C;
        let result = player_log_devices::Entity::update_many()
            .col_expr(
                C::BytesToday,
                Expr::cust_with_values("MAX(0, \"bytes_today\" - ?)", [size]),
            )
            .filter(C::DeviceId.eq(meta.device_id.clone()))
            .filter(C::BytesDay.eq(DbDate(now.date_naive())))
            .exec(self.db.conn())
            .await;
        if let Err(error) = result {
            tracing::error!("[PlayerLogs] Could not refund a quota charge: {error}");
        }
    }

    // ---- reports and chunks ----

    async fn resolve_report(
        &self,
        meta: &Meta,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, IngestError> {
        if meta.kind == "stream" {
            return Ok(None);
        }
        let Some(code) = &meta.report else {
            return self.create_report(meta).await.map(Some);
        };
        match self.get_report(code).await.map_err(storage)? {
            Some(report)
                if report.device_id == meta.device_id
                    && (now - report.inserted_at.get()).num_seconds()
                        <= REPORT_FOLLOW_UP_SECONDS =>
            {
                Ok(Some(code.clone()))
            }
            _ => Err(IngestError::UnknownReport),
        }
    }

    async fn create_report(&self, meta: &Meta) -> Result<String, IngestError> {
        for _ in 0..5 {
            let code = new_report_code();
            if self.get_report(&code).await.map_err(storage)?.is_some() {
                continue;
            }
            let row = player_log_reports::ActiveModel {
                code: Set(code.clone()),
                device_id: Set(meta.device_id.clone()),
                note: Set(meta.note.clone()),
                inserted_at: Set(UtcSeconds::new(self.clock.now())),
            };
            player_log_reports::Entity::insert(row)
                .exec_without_returning(self.db.conn())
                .await
                .map_err(storage)?;
            return Ok(code);
        }
        Err(IngestError::Storage(":no_free_report_code".to_owned()))
    }

    async fn store_chunk(
        &self,
        batch: &Batch,
        code: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<(), IngestError> {
        let first_t = batch.records.iter().map(|r| r.t).min().unwrap_or(0);
        let last_t = batch.records.iter().map(|r| r.t).max().unwrap_or(0);
        let path = Store::meta_path(&batch.meta, code, now.date_naive(), first_t);
        let mut lines = Vec::with_capacity(usize::try_from(batch.size).unwrap_or(0));
        for record in &batch.records {
            lines.extend_from_slice(record.line.as_bytes());
            lines.push(b'\n');
        }
        let store = self.store.clone();
        let write_path = path.clone();
        let bytes = tokio::task::spawn_blocking(move || store.write(&write_path, &lines))
            .await
            .map_err(storage)?
            .map_err(storage)?;
        let row = player_log_chunks::ActiveModel {
            id: NotSet,
            device_id: Set(batch.meta.device_id.clone()),
            kind: Set(batch.meta.kind.clone()),
            path: Set(path.clone()),
            first_t: Set(first_t),
            last_t: Set(last_t),
            line_count: Set(i64::try_from(batch.records.len()).unwrap_or(i64::MAX)),
            bytes: Set(i64::try_from(bytes).unwrap_or(i64::MAX)),
            sessions: Set(sessions_json(&batch.records)),
            report_code: Set(code.map(str::to_owned)),
            inserted_at: Set(UtcSeconds::new(self.clock.now())),
        };
        if let Err(error) = player_log_chunks::Entity::insert(row)
            .exec_without_returning(self.db.conn())
            .await
        {
            self.store.delete(&path);
            return Err(storage(error));
        }
        Ok(())
    }
}

/// `last_seen_at` and the `COALESCE(new, old)` device fields both quota
/// updates set.
fn with_meta_columns(
    update: sea_orm::UpdateMany<player_log_devices::Entity>,
    meta: &Meta,
    now: DateTime<Utc>,
) -> sea_orm::UpdateMany<player_log_devices::Entity> {
    use player_log_devices::Column as C;
    let coalesce = |value: &Option<String>, column: C| {
        Expr::expr(Func::coalesce([
            Expr::val(value.clone()),
            Expr::col(column),
        ]))
    };
    update
        .col_expr(C::LastSeenAt, Expr::value(UtcSeconds::new(now)))
        .col_expr(C::Name, coalesce(&meta.device_name, C::Name))
        .col_expr(C::Platform, coalesce(&meta.platform, C::Platform))
        .col_expr(C::OsVersion, coalesce(&meta.os_version, C::OsVersion))
        .col_expr(C::AppVersion, coalesce(&meta.app_version, C::AppVersion))
}

/// `Jason.encode!(sessions(records))`: one `{"first","last","n","sid"}` object
/// per session ID, in the order of `Enum.group_by/2`'s map (a `nil` session
/// first, then IDs in byte order; Elixir's order past 32 sessions is a hash
/// order this does not reproduce).
pub fn sessions_json(records: &[Record]) -> String {
    let mut groups: std::collections::BTreeMap<Option<&str>, (i64, i64, u64)> =
        std::collections::BTreeMap::new();
    for record in records {
        let entry = groups
            .entry(record.sid.as_deref())
            .or_insert((record.t, record.t, 0));
        entry.0 = entry.0.min(record.t);
        entry.1 = entry.1.max(record.t);
        entry.2 += 1;
    }
    let items: Vec<String> = groups
        .into_iter()
        .map(|(sid, (first, last, n))| {
            let sid = sid.map_or_else(|| "null".to_owned(), json_string);
            format!("{{\"first\":{first},\"last\":{last},\"n\":{n},\"sid\":{sid}}}")
        })
        .collect();
    format!("[{}]", items.join(","))
}

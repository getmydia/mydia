//! `MetadataRelay.Backup`: vaults, members and slot ciphertext.
//!
//! Public keys, ids and envelopes come in as raw bytes (signers 32 bytes, ids
//! lowercase hex) and are stored base64url without padding. Functions that
//! return keys or envelopes decode them back to raw bytes, so the HTTP layer
//! base64url encodes them on the way out.
//!
//! Every Elixir `Repo.transaction(..., mode: :immediate)` is a
//! [`Db::write_txn`] (`BEGIN IMMEDIATE`); a `Repo.rollback(reason)` is a
//! [`BackupError`] returned from inside it.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use mydia_core::clock::Clock;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::types::UtcMicros;
use mydia_db::{Db, DbError};
use sea_orm::sea_query::{Expr, OnConflict};
use sea_orm::{
    ActiveValue::Set, ColumnTrait as _, ConnectionTrait, DatabaseTransaction, DbErr,
    EntityTrait as _, PaginatorTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _,
    SqlErr, TransactionTrait as _,
};
use sha2::{Digest as _, Sha256};

use super::auth::{decode_b64url, encode_b64url};
use super::store::{self, Store};
use crate::AppState;
use crate::db::entities::{backup_members, backup_slots, backup_vaults};
use crate::ops::rate_limit::RateLimiter;
use crate::player_logs::store::lower_hex;

/// `@max_slot_bytes`: 4 MiB.
pub const MAX_SLOT_BYTES: usize = 4_194_304;
/// `@write_limit` writes per vault per `@write_window_ms`.
pub const WRITE_LIMIT: u32 = 600;
pub const WRITE_WINDOW: Duration = Duration::from_hours(1);
const READ_ATTEMPTS: u32 = 3;
/// `@max_members`, the recovery member included.
pub const MAX_MEMBERS: usize = 16;
/// `@idle_days`: the sweep deletes vaults with no write for this long.
pub const IDLE_DAYS: i64 = 180;
const SWEEP_BATCH: u64 = 500;

/// A test hook run at a fixed point inside an operation (Elixir's
/// `opts[:after_row]`, `opts[:after_member]`).
pub type Hook<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// `opts[:after_select]` of [`Backup::sweep_with`]: called with each batch's
/// selected ids.
pub type SelectHook<'a> = &'a (dyn Fn(Vec<String>) -> Hook<'static> + Sync);

/// The `{:error, reason}` atoms of `MetadataRelay.Backup` (and the handler's
/// `vault_not_found`). [`BackupError::code`] is the `error` of the response
/// body, [`BackupError::status`] its status as `Backup.Handler.status/1`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BackupError {
    #[error("vault_taken")]
    VaultTaken,
    #[error("lookup_taken")]
    LookupTaken,
    #[error("invalid")]
    Invalid,
    #[error("relay_full")]
    RelayFull,
    #[error("not_found")]
    NotFound,
    #[error("vault_not_found")]
    VaultNotFound,
    #[error("not_member")]
    NotMember,
    #[error("not_owner")]
    NotOwner,
    #[error("precondition_failed")]
    PreconditionFailed,
    #[error("too_large")]
    TooLarge,
    #[error("stale_epoch")]
    StaleEpoch,
    #[error("conflict")]
    Conflict,
    #[error("too_many_members")]
    TooManyMembers,
    #[error("rate_limited")]
    RateLimited,
    #[error("storage")]
    Storage,
    /// A database failure; Elixir raises (a 500). The detail is for the log.
    #[error("database error: {0}")]
    Db(String),
}

impl BackupError {
    /// The Elixir reason atom; `internal` for [`BackupError::Db`], which
    /// Elixir never renders as an error code (it raises).
    pub fn code(&self) -> &'static str {
        match self {
            BackupError::VaultTaken => "vault_taken",
            BackupError::LookupTaken => "lookup_taken",
            BackupError::Invalid => "invalid",
            BackupError::RelayFull => "relay_full",
            BackupError::NotFound => "not_found",
            BackupError::VaultNotFound => "vault_not_found",
            BackupError::NotMember => "not_member",
            BackupError::NotOwner => "not_owner",
            BackupError::PreconditionFailed => "precondition_failed",
            BackupError::TooLarge => "too_large",
            BackupError::StaleEpoch => "stale_epoch",
            BackupError::Conflict => "conflict",
            BackupError::TooManyMembers => "too_many_members",
            BackupError::RateLimited => "rate_limited",
            BackupError::Storage => "storage",
            BackupError::Db(_) => "internal",
        }
    }

    /// `Backup.Handler.status/1`; 500 for [`BackupError::Db`].
    pub fn status(&self) -> u16 {
        match self {
            BackupError::NotMember | BackupError::NotOwner => 403,
            BackupError::NotFound | BackupError::VaultNotFound => 404,
            BackupError::PreconditionFailed => 412,
            BackupError::Conflict | BackupError::StaleEpoch | BackupError::VaultTaken => 409,
            BackupError::TooLarge => 413,
            BackupError::Invalid | BackupError::LookupTaken | BackupError::TooManyMembers => 422,
            BackupError::RateLimited => 429,
            BackupError::RelayFull => 507,
            BackupError::Storage => 503,
            BackupError::Db(_) => 500,
        }
    }
}

impl Classify for BackupError {
    fn kind(&self) -> ErrorKind {
        match self {
            BackupError::NotFound | BackupError::VaultNotFound => ErrorKind::NotFound,
            BackupError::Invalid
            | BackupError::LookupTaken
            | BackupError::TooManyMembers
            | BackupError::TooLarge => ErrorKind::Invalid,
            BackupError::NotMember | BackupError::NotOwner => ErrorKind::Forbidden,
            BackupError::VaultTaken
            | BackupError::Conflict
            | BackupError::StaleEpoch
            | BackupError::PreconditionFailed => ErrorKind::Conflict,
            BackupError::RateLimited | BackupError::RelayFull | BackupError::Storage => {
                ErrorKind::Unavailable
            }
            BackupError::Db(_) => ErrorKind::Internal,
        }
    }
}

impl From<DbErr> for BackupError {
    fn from(error: DbErr) -> Self {
        BackupError::Db(error.to_string())
    }
}

/// `create_vault/1`'s attributes (raw bytes, ids as given).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewVault {
    pub vault_id: String,
    pub signer: Vec<u8>,
    pub slot_id: String,
    pub envelope: Vec<u8>,
    pub box_pub: Vec<u8>,
    pub recovery_signer: Vec<u8>,
    pub recovery_slot_id: String,
    pub recovery_envelope: Vec<u8>,
    pub recovery_box_pub: Vec<u8>,
    pub lookup_hash: String,
}

/// An `add` entry of a member change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddedMember {
    pub signer: Vec<u8>,
    pub slot_id: String,
    pub box_pub: Vec<u8>,
}

/// The `recovery` of a member change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRecovery {
    pub signer: Vec<u8>,
    pub slot_id: String,
    pub envelope: Vec<u8>,
    pub box_pub: Vec<u8>,
    pub lookup_hash: String,
}

/// `update_members/3`'s change. The handler defaults `new_epoch` to
/// `expected_epoch`; `envelopes` is keyed by raw signer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MemberChange {
    pub expected_epoch: i64,
    pub new_epoch: i64,
    pub add: Vec<AddedMember>,
    pub remove: Vec<Vec<u8>>,
    pub envelopes: BTreeMap<Vec<u8>, Vec<u8>>,
    pub recovery: Option<NewRecovery>,
}

/// One member in a [`Manifest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestMember {
    pub signer: Vec<u8>,
    pub box_pub: Vec<u8>,
    pub slot_id: String,
    pub recovery: bool,
}

/// One written slot in a [`Manifest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestSlot {
    pub slot_id: String,
    pub seq: i64,
    pub epoch: i64,
    pub size: i64,
    pub updated_at: DateTime<Utc>,
}

/// `manifest/3`'s map: members and slots ordered by slot id, `envelope` the
/// requester's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub epoch: i64,
    pub members: Vec<ManifestMember>,
    pub envelope: Vec<u8>,
    pub recovery_signer: Vec<u8>,
    pub slots: Vec<ManifestSlot>,
}

/// The backup context: database, slot files, the shared rate limiter and the
/// relay-wide caps (`BACKUP_MAX_BYTES`, `BACKUP_MAX_VAULTS`).
#[derive(Clone)]
pub struct Backup {
    db: Db,
    store: Store,
    limiter: Arc<RateLimiter>,
    clock: Arc<dyn Clock>,
    max_bytes: u64,
    max_vaults: u64,
}

impl Backup {
    pub fn new(
        db: Db,
        store: Store,
        limiter: Arc<RateLimiter>,
        clock: Arc<dyn Clock>,
        max_bytes: u64,
        max_vaults: u64,
    ) -> Backup {
        Backup {
            db,
            store,
            limiter,
            clock,
            max_bytes,
            max_vaults,
        }
    }

    /// The context as `state` configures it.
    pub fn from_state(state: &AppState) -> Backup {
        Backup::new(
            state.db.clone(),
            Store::from_config(&state.config),
            Arc::clone(&state.rate_limiter),
            Arc::clone(&state.clock),
            state.config.backup_max_bytes,
            state.config.backup_max_vaults,
        )
    }

    /// This context with other caps (tests set them as Elixir's `set_cap`).
    #[must_use]
    pub fn with_limits(mut self, max_bytes: u64, max_vaults: u64) -> Backup {
        self.max_bytes = max_bytes;
        self.max_vaults = max_vaults;
        self
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    /// `create_vault/1`: vault `vault_id` at epoch 1 with the first device
    /// and the recovery member. `RelayFull` once the relay holds
    /// `BACKUP_MAX_VAULTS` vaults. Every check runs in one write
    /// transaction.
    pub async fn create_vault(&self, attrs: &NewVault) -> Result<String, BackupError> {
        if !valid_create(attrs) {
            return Err(BackupError::Invalid);
        }
        let attrs = attrs.clone();
        let max_vaults = self.max_vaults;
        let now = UtcMicros::new(self.clock.now());
        in_txn(&self.db, move |txn| {
            Box::pin(async move {
                let id = attrs.vault_id.clone();
                let taken = backup_vaults::Entity::find_by_id(id.clone())
                    .count(txn)
                    .await?;
                if taken > 0 {
                    return Err(BackupError::VaultTaken);
                }
                if backup_vaults::Entity::find().count(txn).await? >= max_vaults {
                    return Err(BackupError::RelayFull);
                }
                let vault = backup_vaults::ActiveModel {
                    id: Set(id.clone()),
                    epoch: Set(1),
                    lookup_hash: Set(attrs.lookup_hash.clone()),
                    recovery_signer: Set(encode_b64url(&attrs.recovery_signer)),
                    recovery_envelope: Set(encode_b64url(&attrs.recovery_envelope)),
                    last_write_at: Set(Some(now)),
                    inserted_at: Set(now),
                    updated_at: Set(now),
                };
                if let Err(error) = backup_vaults::Entity::insert(vault)
                    .exec_without_returning(txn)
                    .await
                {
                    return Err(match unique_violation(&error) {
                        Some(msg) if msg.contains("backup_vaults.lookup_hash") => {
                            BackupError::LookupTaken
                        }
                        Some(msg) if msg.contains("backup_vaults.id") => BackupError::VaultTaken,
                        _ => BackupError::Invalid,
                    });
                }
                for (signer, slot_id, envelope, box_pub) in [
                    (
                        &attrs.signer,
                        &attrs.slot_id,
                        &attrs.envelope,
                        &attrs.box_pub,
                    ),
                    (
                        &attrs.recovery_signer,
                        &attrs.recovery_slot_id,
                        &attrs.recovery_envelope,
                        &attrs.recovery_box_pub,
                    ),
                ] {
                    insert_member(
                        txn,
                        &id,
                        encode_b64url(signer),
                        slot_id.clone(),
                        encode_b64url(envelope),
                        encode_b64url(box_pub),
                        now,
                    )
                    .await?;
                }
                Ok(id)
            })
        })
        .await
    }

    /// `lookup/1`: the vault whose lookup hash is the SHA-256 of `handle`.
    pub async fn lookup(&self, handle: &[u8]) -> Result<String, BackupError> {
        let hash = lower_hex(&Sha256::digest(handle));
        backup_vaults::Entity::find()
            .select_only()
            .column(backup_vaults::Column::Id)
            .filter(backup_vaults::Column::LookupHash.eq(hash))
            .into_tuple::<String>()
            .one(self.db.conn())
            .await?
            .ok_or(BackupError::NotFound)
    }

    /// `vault_exists?/1`.
    pub async fn vault_exists(&self, vault_id: &str) -> Result<bool, BackupError> {
        if !valid_vault_id(vault_id) {
            return Ok(false);
        }
        Ok(backup_vaults::Entity::find_by_id(vault_id.to_owned())
            .count(self.db.conn())
            .await?
            > 0)
    }

    /// `member?/2`: whether `signer` (32 raw bytes) is a current member.
    pub async fn is_member(&self, vault_id: &str, signer: &[u8]) -> Result<bool, BackupError> {
        if !(valid_vault_id(vault_id) && valid_signer(signer)) {
            return Ok(false);
        }
        Ok(get_member(self.db.conn(), vault_id, signer)
            .await?
            .is_some())
    }

    /// `manifest/3`: the vault manifest for a member and its `ETag`, every row
    /// read in one transaction. `NotFound` when the vault or the member is
    /// missing.
    pub async fn manifest(
        &self,
        vault_id: &str,
        signer: &[u8],
    ) -> Result<(Manifest, String), BackupError> {
        self.manifest_with(vault_id, signer, None).await
    }

    /// [`Backup::manifest`] with `opts[:after_member]`: `hook` runs after the
    /// requester's row is read.
    pub async fn manifest_with(
        &self,
        vault_id: &str,
        signer: &[u8],
        hook: Option<Hook<'_>>,
    ) -> Result<(Manifest, String), BackupError> {
        if !(valid_vault_id(vault_id) && valid_signer(signer)) {
            return Err(BackupError::NotFound);
        }
        let txn = self.db.conn().begin().await?;
        let result = read_manifest(&txn, vault_id, signer, hook).await;
        txn.commit().await?;
        result
    }

    /// `put_slot/6`: writes a slot's ciphertext; `if_match` is the current
    /// seq (`None` for the first write) and `epoch` must be the vault epoch.
    /// Returns the new seq.
    ///
    /// One write transaction: owner, epoch, the vault's write budget, the
    /// relay byte cap, then a conditional update (or an insert that does
    /// nothing on conflict); only when that matches is the file written,
    /// under a fresh generation. The previous seq's file is deleted after
    /// commit. A write that fails `PreconditionFailed` still spent its
    /// budget.
    ///
    /// It runs in a task of its own that the caller awaits, so a client that
    /// goes away mid-request (hyper then drops the handler) cannot leave a
    /// written file without its row, or a replaced file undeleted.
    pub async fn put_slot(
        &self,
        vault_id: &str,
        signer: &[u8],
        slot_id: &str,
        body: Bytes,
        if_match: Option<i64>,
        epoch: i64,
    ) -> Result<i64, BackupError> {
        let this = self.clone();
        let (vault_id, signer, slot_id) =
            (vault_id.to_owned(), signer.to_vec(), slot_id.to_owned());
        let task = tokio::spawn(async move {
            this.put_slot_to_end(&vault_id, &signer, &slot_id, body, if_match, epoch)
                .await
        });
        match task.await {
            Ok(result) => result,
            Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
            Err(_) => Err(BackupError::Storage),
        }
    }

    async fn put_slot_to_end(
        &self,
        vault_id: &str,
        signer: &[u8],
        slot_id: &str,
        body: Bytes,
        if_match: Option<i64>,
        epoch: i64,
    ) -> Result<i64, BackupError> {
        if body.len() > MAX_SLOT_BYTES {
            return Err(BackupError::TooLarge);
        }
        if !(valid_vault_id(vault_id) && valid_signer(signer) && valid_slot_id(slot_id)) {
            return Err(BackupError::NotOwner);
        }
        let this = self.clone();
        let (vault_id, signer, slot_id) =
            (vault_id.to_owned(), signer.to_vec(), slot_id.to_owned());
        let (new_seq, previous) = in_txn(&self.db, move |txn| {
            Box::pin(async move {
                this.write_slot(txn, &vault_id, &signer, &slot_id, body, if_match, epoch)
                    .await
            })
        })
        .await?;
        if let Some(previous) = previous {
            let store = self.store.clone();
            blocking(move || store.delete(&previous)).await;
        }
        Ok(new_seq)
    }

    #[expect(clippy::too_many_arguments, reason = "put_slot/6 plus the transaction")]
    async fn write_slot(
        &self,
        txn: &DatabaseTransaction,
        vault_id: &str,
        signer: &[u8],
        slot_id: &str,
        body: Bytes,
        if_match: Option<i64>,
        epoch: i64,
    ) -> Result<(i64, Option<String>), BackupError> {
        use backup_slots::Column as S;

        // check_owner!: the member owning this slot, never the recovery one.
        let recovery: Option<String> =
            vault_column(txn, vault_id, backup_vaults::Column::RecoverySigner).await?;
        match get_member(txn, vault_id, signer).await? {
            Some(m) if m.slot_id == slot_id && Some(&m.signer) != recovery.as_ref() => {}
            _ => return Err(BackupError::NotOwner),
        }
        // check_epoch!
        let current: Option<i64> =
            vault_column(txn, vault_id, backup_vaults::Column::Epoch).await?;
        if current != Some(epoch) {
            return Err(BackupError::StaleEpoch);
        }
        self.charge_write(vault_id)?;

        // check_capacity!: every slot of every vault, less the one replaced.
        let size = i64::try_from(body.len()).unwrap_or(i64::MAX);
        let total: Option<Option<i64>> = backup_slots::Entity::find()
            .select_only()
            .column_as(S::Size.sum(), "total")
            .into_tuple()
            .one(txn)
            .await?;
        let replaced = slot_row(txn, vault_id, slot_id).await?;
        let replaced_size = replaced.as_ref().map_or(0, |s| s.size);
        let projected =
            i128::from(total.flatten().unwrap_or(0)) - i128::from(replaced_size) + i128::from(size);
        if projected > i128::from(self.max_bytes) {
            return Err(BackupError::RelayFull);
        }

        let new_seq = if_match.unwrap_or(0).saturating_add(1);
        let path = store::slot_path(vault_id, slot_id, new_seq, &store::new_gen())
            .map_err(|_| BackupError::Storage)?;
        let now = UtcMicros::new(self.clock.now());
        let previous = if_match.and(replaced.map(|s| s.path));

        let matched = match if_match {
            None => {
                backup_slots::Entity::insert(backup_slots::ActiveModel {
                    vault_id: Set(vault_id.to_owned()),
                    slot_id: Set(slot_id.to_owned()),
                    seq: Set(new_seq),
                    epoch: Set(epoch),
                    size: Set(size),
                    path: Set(path.clone()),
                    updated_at: Set(now),
                })
                .on_conflict(
                    OnConflict::columns([S::VaultId, S::SlotId])
                        .do_nothing()
                        .to_owned(),
                )
                .exec_without_returning(txn)
                .await?
            }
            Some(seq) => {
                backup_slots::Entity::update_many()
                    .col_expr(S::Seq, Expr::value(new_seq))
                    .col_expr(S::Epoch, Expr::value(epoch))
                    .col_expr(S::Size, Expr::value(size))
                    .col_expr(S::Path, Expr::value(path.clone()))
                    .col_expr(S::UpdatedAt, Expr::value(now))
                    .filter(S::VaultId.eq(vault_id))
                    .filter(S::SlotId.eq(slot_id))
                    .filter(S::Seq.eq(seq))
                    .exec(txn)
                    .await?
                    .rows_affected
            }
        };
        if matched != 1 {
            return Err(BackupError::PreconditionFailed);
        }

        let store = self.store.clone();
        let target = path.clone();
        if blocking(move || store.write(&target, &body)).await.is_err() {
            return Err(BackupError::Storage);
        }

        backup_vaults::Entity::update_many()
            .col_expr(backup_vaults::Column::LastWriteAt, Expr::value(Some(now)))
            .filter(backup_vaults::Column::Id.eq(vault_id))
            .exec(txn)
            .await?;
        Ok((new_seq, previous))
    }

    /// `charge_write/1`: one write against the vault's hourly budget (600);
    /// slot writes and member changes share it.
    pub fn charge_write(&self, vault_id: &str) -> Result<(), BackupError> {
        self.limiter
            .check(
                &format!("backup:vault:{vault_id}"),
                WRITE_LIMIT,
                WRITE_WINDOW,
            )
            .map_err(|_| BackupError::RateLimited)
    }

    /// `get_slot/3`: the slot's ciphertext and seq. A write committing
    /// between the row read and the file read deletes the old file, so on a
    /// missing file the row is re-read and the read retried (up to 3
    /// attempts) when its seq moved.
    pub async fn get_slot(
        &self,
        vault_id: &str,
        slot_id: &str,
    ) -> Result<(Vec<u8>, i64), BackupError> {
        self.get_slot_with(vault_id, slot_id, None).await
    }

    /// [`Backup::get_slot`] with `opts[:after_row]`: `hook` runs after the
    /// first row read.
    pub async fn get_slot_with(
        &self,
        vault_id: &str,
        slot_id: &str,
        mut hook: Option<Hook<'_>>,
    ) -> Result<(Vec<u8>, i64), BackupError> {
        if !(valid_vault_id(vault_id) && valid_slot_id(slot_id)) {
            return Err(BackupError::NotFound);
        }
        let mut attempts = READ_ATTEMPTS;
        loop {
            let Some(row) = slot_row(self.db.conn(), vault_id, slot_id).await? else {
                return Err(BackupError::NotFound);
            };
            if let Some(hook) = hook.take() {
                hook.await;
            }
            let store = self.store.clone();
            let path = row.path.clone();
            if let Ok(body) = blocking(move || store.read(&path)).await {
                return Ok((body, row.seq));
            }
            let current = slot_row(self.db.conn(), vault_id, slot_id)
                .await?
                .map(|s| s.seq);
            if attempts > 1 && current.is_some_and(|seq| seq != row.seq) {
                attempts -= 1;
            } else {
                return Err(BackupError::NotFound);
            }
        }
    }

    /// `delete_vault/1`: the vault row (members and slots cascade) and its
    /// files. An id that is not a vault id is a no-op.
    pub async fn delete_vault(&self, vault_id: &str) -> Result<(), BackupError> {
        if valid_vault_id(vault_id) {
            backup_vaults::Entity::delete_many()
                .filter(backup_vaults::Column::Id.eq(vault_id))
                .exec(self.db.conn())
                .await?;
            self.delete_vault_dir(vault_id).await;
        }
        Ok(())
    }

    async fn delete_vault_dir(&self, vault_id: &str) -> bool {
        let store = self.store.clone();
        let id = vault_id.to_owned();
        blocking(move || store.delete_vault_dir(&id)).await.is_ok()
    }

    /// `sweep/2`: deletes every vault idle for more than 180 days before
    /// `now` (no write since, or never written and created that long ago),
    /// files included. Returns how many.
    pub async fn sweep(&self, now: DateTime<Utc>) -> Result<u64, BackupError> {
        self.sweep_with(now, None).await
    }

    /// [`Backup::sweep`] with `opts[:after_select]`. Each deletion re-checks
    /// the idle condition in its own statement, so a write that lands after
    /// the vault was selected keeps it.
    pub async fn sweep_with(
        &self,
        now: DateTime<Utc>,
        hook: Option<SelectHook<'_>>,
    ) -> Result<u64, BackupError> {
        let cutoff = UtcMicros::new(now - chrono::Duration::days(IDLE_DAYS));
        let idle = || {
            Expr::cust_with_values(
                "COALESCE(\"last_write_at\", \"inserted_at\") < ?",
                [sea_orm::Value::from(cutoff)],
            )
        };
        let mut deleted = 0;
        loop {
            let ids: Vec<String> = backup_vaults::Entity::find()
                .select_only()
                .column(backup_vaults::Column::Id)
                .filter(idle())
                .order_by_asc(backup_vaults::Column::Id)
                .limit(SWEEP_BATCH)
                .into_tuple()
                .all(self.db.conn())
                .await?;
            if let Some(hook) = hook {
                hook(ids.clone()).await;
            }
            for id in &ids {
                let result = backup_vaults::Entity::delete_many()
                    .filter(backup_vaults::Column::Id.eq(id.as_str()))
                    .filter(idle())
                    .exec(self.db.conn())
                    .await?;
                if result.rows_affected == 1 && self.delete_vault_dir(id).await {
                    deleted += 1;
                }
            }
            if ids.len() as u64 != SWEEP_BATCH {
                return Ok(deleted);
            }
        }
    }

    /// `update_members/3`: adds members, removes members, replaces the
    /// recovery key or rotates the vault key, compare-and-swapped on the
    /// epoch. `signer` must be a current member (the recovery signer
    /// qualifies). Returns the epoch after the change; files of removed
    /// members are deleted after commit. Does not charge the write budget
    /// (the handler calls [`Backup::charge_write`] first).
    pub async fn update_members(
        &self,
        vault_id: &str,
        signer: &[u8],
        change: &MemberChange,
    ) -> Result<i64, BackupError> {
        if !(valid_vault_id(vault_id) && valid_signer(signer)) {
            return Err(BackupError::NotMember);
        }
        let (vault_id, signer, change) = (vault_id.to_owned(), signer.to_vec(), change.clone());
        let now = UtcMicros::new(self.clock.now());
        let (epoch, paths) = in_txn(&self.db, move |txn| {
            Box::pin(
                async move { apply_member_change(txn, &vault_id, &signer, &change, now).await },
            )
        })
        .await?;
        let store = self.store.clone();
        blocking(move || {
            for path in &paths {
                store.delete(path);
            }
        })
        .await;
        Ok(epoch)
    }
}

// ---- manifest ---------------------------------------------------------------

async fn read_manifest(
    txn: &DatabaseTransaction,
    vault_id: &str,
    signer: &[u8],
    hook: Option<Hook<'_>>,
) -> Result<(Manifest, String), BackupError> {
    let Some(me) = get_member(txn, vault_id, signer).await? else {
        return Err(BackupError::NotFound);
    };
    if let Some(hook) = hook {
        hook.await;
    }
    let Some(vault) = backup_vaults::Entity::find_by_id(vault_id.to_owned())
        .one(txn)
        .await?
    else {
        return Err(BackupError::NotFound);
    };
    let members = backup_members::Entity::find()
        .filter(backup_members::Column::VaultId.eq(vault_id))
        .order_by_asc(backup_members::Column::SlotId)
        .all(txn)
        .await?;
    let slots = backup_slots::Entity::find()
        .filter(backup_slots::Column::VaultId.eq(vault_id))
        .order_by_asc(backup_slots::Column::SlotId)
        .all(txn)
        .await?;

    let etag = etag(&vault, members.len(), &slots);
    let manifest = Manifest {
        epoch: vault.epoch,
        members: members
            .iter()
            .map(|m| {
                Ok(ManifestMember {
                    signer: unb64(&m.signer)?,
                    box_pub: unb64(&m.box_pub)?,
                    slot_id: m.slot_id.clone(),
                    recovery: m.signer == vault.recovery_signer,
                })
            })
            .collect::<Result<_, BackupError>>()?,
        envelope: unb64(&me.envelope)?,
        recovery_signer: unb64(&vault.recovery_signer)?,
        slots: slots
            .into_iter()
            .map(|s| ManifestSlot {
                slot_id: s.slot_id,
                seq: s.seq,
                epoch: s.epoch,
                size: s.size,
                updated_at: s.updated_at.get(),
            })
            .collect(),
    };
    Ok((manifest, etag))
}

/// `"<epoch>-<sum of seqs>-<member count>-<newest slot write, unix µs>"`,
/// quoted.
fn etag(vault: &backup_vaults::Model, members: usize, slots: &[backup_slots::Model]) -> String {
    let seqs: i64 = slots.iter().map(|s| s.seq).sum();
    let newest = slots
        .iter()
        .map(|s| s.updated_at.get().timestamp_micros())
        .max()
        .unwrap_or(0);
    format!("\"{}-{seqs}-{members}-{newest}\"", vault.epoch)
}

// ---- member changes ---------------------------------------------------------

/// The caller's change in base64url, as `parse_change/1` normalises it.
struct Change {
    expected_epoch: i64,
    new_epoch: i64,
    rotate: bool,
    add: Vec<Added>,
    remove: Vec<String>,
    envelopes: BTreeMap<String, String>,
    recovery: Option<Recovery>,
}

#[derive(Clone)]
struct Added {
    signer: String,
    slot_id: String,
    box_pub: String,
}

struct Recovery {
    signer: String,
    slot_id: String,
    envelope: String,
    lookup_hash: String,
    box_pub: String,
}

struct Plan {
    removed: Vec<String>,
    added: Vec<(Added, String)>,
    final_count: usize,
    envelopes: BTreeMap<String, String>,
}

async fn apply_member_change(
    txn: &DatabaseTransaction,
    vault_id: &str,
    signer: &[u8],
    change: &MemberChange,
    now: UtcMicros,
) -> Result<(i64, Vec<String>), BackupError> {
    use backup_vaults::Column as V;

    let vault = backup_vaults::Entity::find_by_id(vault_id.to_owned())
        .one(txn)
        .await?
        .ok_or(BackupError::NotMember)?;
    get_member(txn, vault_id, signer)
        .await?
        .ok_or(BackupError::NotMember)?;

    let c = parse_change(change)?;
    if c.expected_epoch != vault.epoch {
        return Err(BackupError::Conflict);
    }
    let members = backup_members::Entity::find()
        .filter(backup_members::Column::VaultId.eq(vault_id))
        .all(txn)
        .await?;
    let plan = plan_members(&vault, &members, &c)?;
    if plan.final_count > MAX_MEMBERS {
        return Err(BackupError::TooManyMembers);
    }

    // A member change is activity too: the idle sweep keys on last_write_at.
    let swapped = backup_vaults::Entity::update_many()
        .col_expr(V::Epoch, Expr::value(c.new_epoch))
        .col_expr(V::LastWriteAt, Expr::value(Some(now)))
        .filter(V::Id.eq(vault_id))
        .filter(V::Epoch.eq(c.expected_epoch))
        .exec(txn)
        .await?;
    if swapped.rows_affected != 1 {
        return Err(BackupError::Conflict);
    }

    let paths = delete_members(txn, vault_id, &plan.removed).await?;

    for (m, envelope) in &plan.added {
        insert_member(
            txn,
            vault_id,
            m.signer.clone(),
            m.slot_id.clone(),
            envelope.clone(),
            m.box_pub.clone(),
            now,
        )
        .await?;
    }

    if c.rotate {
        for (member, envelope) in &plan.envelopes {
            backup_members::Entity::update_many()
                .col_expr(
                    backup_members::Column::Envelope,
                    Expr::value(envelope.clone()),
                )
                .filter(backup_members::Column::VaultId.eq(vault_id))
                .filter(backup_members::Column::Signer.eq(member.as_str()))
                .exec(txn)
                .await?;
        }
        if c.recovery.is_none() {
            let envelope = plan
                .envelopes
                .get(&vault.recovery_signer)
                .cloned()
                .ok_or(BackupError::Invalid)?;
            backup_vaults::Entity::update_many()
                .col_expr(V::RecoveryEnvelope, Expr::value(envelope))
                .filter(V::Id.eq(vault_id))
                .exec(txn)
                .await?;
        }
    }

    if let Some(r) = &c.recovery {
        // replace_recovery: a changeset update, so `updated_at` moves too;
        // any failure (a taken lookup hash) is :invalid.
        let replaced = backup_vaults::Entity::update_many()
            .col_expr(V::RecoverySigner, Expr::value(r.signer.clone()))
            .col_expr(V::RecoveryEnvelope, Expr::value(r.envelope.clone()))
            .col_expr(V::LookupHash, Expr::value(r.lookup_hash.clone()))
            .col_expr(V::UpdatedAt, Expr::value(now))
            .filter(V::Id.eq(vault_id))
            .exec(txn)
            .await;
        if replaced.is_err() {
            return Err(BackupError::Invalid);
        }
    }

    Ok((c.new_epoch, paths))
}

fn parse_change(change: &MemberChange) -> Result<Change, BackupError> {
    let expected = change.expected_epoch;
    let new = change.new_epoch;
    let rotate = expected.checked_add(1) == Some(new);
    if !(new == expected || rotate) {
        return Err(BackupError::Invalid);
    }
    let add = change
        .add
        .iter()
        .map(|a| {
            if !valid_slot_id(&a.slot_id) {
                return Err(BackupError::Invalid);
            }
            Ok(Added {
                signer: signer_b64(&a.signer)?,
                slot_id: a.slot_id.clone(),
                box_pub: signer_b64(&a.box_pub)?,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let remove = change
        .remove
        .iter()
        .map(|s| signer_b64(s))
        .collect::<Result<Vec<_>, _>>()?;
    let envelopes = change
        .envelopes
        .iter()
        .map(|(s, e)| Ok((signer_b64(s)?, envelope_b64(e)?)))
        .collect::<Result<BTreeMap<_, _>, BackupError>>()?;
    let recovery = match &change.recovery {
        None => None,
        Some(r) => {
            if !(valid_slot_id(&r.slot_id) && valid_lookup_hash(&r.lookup_hash)) {
                return Err(BackupError::Invalid);
            }
            Some(Recovery {
                signer: signer_b64(&r.signer)?,
                slot_id: r.slot_id.clone(),
                envelope: envelope_b64(&r.envelope)?,
                lookup_hash: r.lookup_hash.clone(),
                box_pub: signer_b64(&r.box_pub)?,
            })
        }
    };
    Ok(Change {
        expected_epoch: expected,
        new_epoch: new,
        rotate,
        add,
        remove,
        envelopes,
        recovery,
    })
}

/// `plan_members/3`: validates the change against the current members.
fn plan_members(
    vault: &backup_vaults::Model,
    members: &[backup_members::Model],
    c: &Change,
) -> Result<Plan, BackupError> {
    let current: BTreeSet<&str> = members.iter().map(|m| m.signer.as_str()).collect();
    let old_recovery = vault.recovery_signer.as_str();
    let new_recovery = c
        .recovery
        .as_ref()
        .map_or(old_recovery, |r| r.signer.as_str());

    let mut seen = HashSet::new();
    let removed: Vec<&str> = c
        .remove
        .iter()
        .map(String::as_str)
        .filter(|s| seen.insert(*s))
        .collect();
    let added_signers: Vec<&str> = c.add.iter().map(|a| a.signer.as_str()).collect();

    let replaced_recovery = c.recovery.is_some() && new_recovery != old_recovery;
    let mut removed_all: Vec<&str> = Vec::new();
    if replaced_recovery {
        removed_all.push(old_recovery);
    }
    removed_all.extend(&removed);
    let removed_set: BTreeSet<&str> = removed_all.iter().copied().collect();

    let survivors: BTreeSet<&str> = current.difference(&removed_set).copied().collect();
    let mut final_set = survivors.clone();
    final_set.extend(&added_signers);
    if c.recovery.is_some() {
        final_set.insert(new_recovery);
    }

    let mut slot_ids: Vec<&str> = members
        .iter()
        .filter(|m| !removed_set.contains(m.signer.as_str()))
        .map(|m| m.slot_id.as_str())
        .collect();
    slot_ids.extend(c.add.iter().map(|a| a.slot_id.as_str()));
    if let (true, Some(r)) = (replaced_recovery, &c.recovery) {
        slot_ids.push(&r.slot_id);
    }

    let invalid = !removed.iter().all(|s| current.contains(s))
        || (c.recovery.is_some() && !replaced_recovery)
        || (removed.contains(&old_recovery) && !replaced_recovery)
        || ((!removed.is_empty() || c.recovery.is_some()) && !c.rotate)
        || added_signers.len() != added_signers.iter().collect::<HashSet<_>>().len()
        || added_signers
            .iter()
            .any(|s| survivors.contains(s) || *s == new_recovery)
        || (replaced_recovery && current.contains(new_recovery))
        || slot_ids.len() != slot_ids.iter().collect::<HashSet<_>>().len();
    if invalid {
        return Err(BackupError::Invalid);
    }

    let expected_keys: BTreeSet<&str> = if !c.rotate {
        added_signers.iter().copied().collect()
    } else if c.recovery.is_some() {
        final_set
            .iter()
            .copied()
            .filter(|s| *s != new_recovery)
            .collect()
    } else {
        final_set.clone()
    };
    let given_keys: BTreeSet<&str> = c
        .envelopes
        .keys()
        .map(String::as_str)
        .filter(|s| c.recovery.is_none() || *s != new_recovery)
        .collect();
    if given_keys != expected_keys {
        return Err(BackupError::Invalid);
    }

    let mut envelopes = c.envelopes.clone();
    if let Some(r) = &c.recovery {
        envelopes.insert(r.signer.clone(), r.envelope.clone());
    }
    let mut added = c.add.clone();
    if let (true, Some(r)) = (replaced_recovery, &c.recovery) {
        added.push(Added {
            signer: r.signer.clone(),
            slot_id: r.slot_id.clone(),
            box_pub: r.box_pub.clone(),
        });
    }
    let added = added
        .into_iter()
        .map(|a| {
            let envelope = envelopes
                .get(&a.signer)
                .cloned()
                .ok_or(BackupError::Invalid)?;
            Ok((a, envelope))
        })
        .collect::<Result<Vec<_>, BackupError>>()?;

    Ok(Plan {
        removed: removed_all.into_iter().map(str::to_owned).collect(),
        added,
        final_count: final_set.len(),
        envelopes,
    })
}

/// Deletes the removed members and their slot rows; returns the slot files.
async fn delete_members(
    txn: &DatabaseTransaction,
    vault_id: &str,
    removed: &[String],
) -> Result<Vec<String>, BackupError> {
    if removed.is_empty() {
        return Ok(Vec::new());
    }
    let slot_ids: Vec<String> = backup_members::Entity::find()
        .select_only()
        .column(backup_members::Column::SlotId)
        .filter(backup_members::Column::VaultId.eq(vault_id))
        .filter(backup_members::Column::Signer.is_in(removed.iter().cloned()))
        .into_tuple()
        .all(txn)
        .await?;
    let paths: Vec<String> = backup_slots::Entity::find()
        .select_only()
        .column(backup_slots::Column::Path)
        .filter(backup_slots::Column::VaultId.eq(vault_id))
        .filter(backup_slots::Column::SlotId.is_in(slot_ids.iter().cloned()))
        .into_tuple()
        .all(txn)
        .await?;
    backup_slots::Entity::delete_many()
        .filter(backup_slots::Column::VaultId.eq(vault_id))
        .filter(backup_slots::Column::SlotId.is_in(slot_ids))
        .exec(txn)
        .await?;
    backup_members::Entity::delete_many()
        .filter(backup_members::Column::VaultId.eq(vault_id))
        .filter(backup_members::Column::Signer.is_in(removed.iter().cloned()))
        .exec(txn)
        .await?;
    Ok(paths)
}

// ---- helpers ----------------------------------------------------------------

/// Runs `f` in [`Db::write_txn`]: commits on `Ok`, rolls back on any `Err`,
/// returning the closure's [`BackupError`] (`Repo.rollback(reason)`).
async fn in_txn<T, F>(db: &Db, f: F) -> Result<T, BackupError>
where
    F: for<'c> FnOnce(
            &'c DatabaseTransaction,
        ) -> Pin<Box<dyn Future<Output = Result<T, BackupError>> + Send + 'c>>
        + Send,
    T: Send + 'static,
{
    let reason: Arc<Mutex<Option<BackupError>>> = Arc::new(Mutex::new(None));
    let slot = Arc::clone(&reason);
    let result = db
        .write_txn(move |txn| {
            let work = f(txn);
            Box::pin(async move {
                work.await.map_err(|error| {
                    *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
                    DbError::Query(DbErr::Custom("backup: rolled back".to_owned()))
                })
            })
        })
        .await;
    result.map_err(|error| {
        reason
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .unwrap_or_else(|| BackupError::Db(error.to_string()))
    })
}

/// Runs blocking file work off the async threads. A panic in `f` is
/// re-raised.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    match tokio::task::spawn_blocking(f).await {
        Ok(value) => value,
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}

fn unique_violation(error: &DbErr) -> Option<String> {
    match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(msg)) => Some(msg),
        _ => None,
    }
}

async fn insert_member<C: ConnectionTrait>(
    conn: &C,
    vault_id: &str,
    signer: String,
    slot_id: String,
    envelope: String,
    box_pub: String,
    now: UtcMicros,
) -> Result<(), BackupError> {
    backup_members::Entity::insert(backup_members::ActiveModel {
        vault_id: Set(vault_id.to_owned()),
        signer: Set(signer),
        slot_id: Set(slot_id),
        envelope: Set(envelope),
        box_pub: Set(box_pub),
        inserted_at: Set(now),
    })
    .exec_without_returning(conn)
    .await?;
    Ok(())
}

async fn get_member<C: ConnectionTrait>(
    conn: &C,
    vault_id: &str,
    signer: &[u8],
) -> Result<Option<backup_members::Model>, DbErr> {
    backup_members::Entity::find_by_id((vault_id.to_owned(), encode_b64url(signer)))
        .one(conn)
        .await
}

async fn slot_row<C: ConnectionTrait>(
    conn: &C,
    vault_id: &str,
    slot_id: &str,
) -> Result<Option<backup_slots::Model>, DbErr> {
    backup_slots::Entity::find_by_id((vault_id.to_owned(), slot_id.to_owned()))
        .one(conn)
        .await
}

async fn vault_column<C, T>(
    conn: &C,
    vault_id: &str,
    column: backup_vaults::Column,
) -> Result<Option<T>, DbErr>
where
    C: ConnectionTrait,
    T: sea_orm::TryGetableMany,
{
    backup_vaults::Entity::find()
        .select_only()
        .column(column)
        .filter(backup_vaults::Column::Id.eq(vault_id))
        .into_tuple::<T>()
        .one(conn)
        .await
}

fn valid_create(a: &NewVault) -> bool {
    valid_vault_id(&a.vault_id)
        && valid_signer(&a.box_pub)
        && valid_signer(&a.recovery_box_pub)
        && valid_signer(&a.signer)
        && valid_signer(&a.recovery_signer)
        && a.signer != a.recovery_signer
        && valid_slot_id(&a.slot_id)
        && valid_slot_id(&a.recovery_slot_id)
        && a.slot_id != a.recovery_slot_id
        && !a.envelope.is_empty()
        && !a.recovery_envelope.is_empty()
        && valid_lookup_hash(&a.lookup_hash)
}

fn signer_b64(bytes: &[u8]) -> Result<String, BackupError> {
    if valid_signer(bytes) {
        Ok(encode_b64url(bytes))
    } else {
        Err(BackupError::Invalid)
    }
}

fn envelope_b64(bytes: &[u8]) -> Result<String, BackupError> {
    if bytes.is_empty() {
        Err(BackupError::Invalid)
    } else {
        Ok(encode_b64url(bytes))
    }
}

/// `Base.url_decode64!(text, padding: false)` of a stored value.
fn unb64(text: &str) -> Result<Vec<u8>, BackupError> {
    if text.ends_with('=') {
        return Err(BackupError::Db(format!("stored value is padded: {text:?}")));
    }
    decode_b64url(text)
        .ok_or_else(|| BackupError::Db(format!("stored value is not base64url: {text:?}")))
}

fn lower_hex_of_len(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `@vault_id`: 32 lowercase hex.
pub fn valid_vault_id(id: &str) -> bool {
    lower_hex_of_len(id, 32)
}

/// `@slot_id`: 16 lowercase hex.
pub fn valid_slot_id(id: &str) -> bool {
    lower_hex_of_len(id, 16)
}

/// `@lookup_hash`: 64 lowercase hex.
pub fn valid_lookup_hash(hash: &str) -> bool {
    lower_hex_of_len(hash, 64)
}

fn valid_signer(bytes: &[u8]) -> bool {
    bytes.len() == 32
}

//! Release blacklist service and helpers (`Mydia.Downloads.Blacklists`,
//! `Mydia.Downloads.ReleaseBlacklist`).

use chrono::{DateTime, Utc};
use mydia_db::types::{DbUuid, UtcMicros};
use mydia_indexers::model::SearchResult;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, Condition, EntityTrait as _, NotSet,
    PaginatorTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _, Set,
};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::clients::helpers;
use crate::clients::torrent_hash;
use crate::entities::{downloads, release_blacklist};
use crate::error::DownloadsError;
use crate::model::ReleaseBlacklistView;
use crate::service::Downloads;
use crate::settings::release_blacklist_default_ttl_days;

/// Options for inserting a ban (`Blacklists.add/5`).
#[derive(Debug, Clone, Default)]
pub struct BanOptions {
    /// `Some(None)` blocks forever; `Some(Some(at))` sets the expiry; `None`
    /// uses `ttl_days` (or the configured default).
    pub expires_at: Option<Option<DateTime<Utc>>>,
    pub ttl_days: Option<i64>,
    pub info_hash: Option<String>,
    pub fallback_guid: Option<String>,
}

impl TryFrom<release_blacklist::Model> for ReleaseBlacklistView {
    type Error = DownloadsError;

    fn try_from(model: release_blacklist::Model) -> Result<Self, Self::Error> {
        Ok(Self {
            id: model.id.0,
            indexer: model.indexer,
            redacted_guid: helpers::redact_url(&model.guid),
            guid: model.guid,
            title: model.title,
            failure_reason: model.failure_reason,
            expires_at: model.expires_at.map(UtcMicros::get),
            inserted_at: Some(model.inserted_at.get()),
            info_hash: model.info_hash,
            fallback_guid: model.fallback_guid,
        })
    }
}

pub fn normalize_indexer(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

pub fn normalize_info_hash(hash: &str) -> String {
    hash.trim().to_ascii_lowercase()
}

/// `Blacklists.fallback_guid/1`: `sha256:` of `(indexer, title, size)`.
pub fn fallback_guid(indexer: Option<&str>, title: Option<&str>, size: Option<i64>) -> String {
    let payload = format!(
        "{}|{}|{}",
        indexer.unwrap_or(""),
        title.unwrap_or(""),
        size.unwrap_or(0)
    );
    let mut hasher = Sha256::new();
    hasher.update(payload.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::from("sha256:");
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Ban reason: the release was imported for a film and left only an extra.
pub(crate) const ONLY_EXTRAS: &str = "only_extras";
/// Reason of an expired row that bans nothing: an admin lifted the ban above.
/// It is not listed, and is gone once the release is grabbed.
const UNBLOCKED: &str = "unblocked";

/// Refuses the reserved reason. Every reason a caller supplies passes here
/// before anything changes.
pub(crate) fn check_reason(failure_reason: &str) -> Result<(), DownloadsError> {
    if failure_reason == UNBLOCKED {
        return Err(DownloadsError::invalid("failure_reason is reserved"));
    }
    Ok(())
}

/// A search result's own guid (else its fallback) and the fallback key.
fn result_guids(result: &SearchResult) -> (String, String) {
    let fallback = fallback_guid(
        Some(result.indexer.as_str()),
        Some(result.title.as_str()),
        Some(result.size),
    );
    let guid = result
        .guid
        .as_deref()
        .filter(|guid| !guid.is_empty())
        .map_or_else(|| fallback.clone(), str::to_owned);
    (guid, fallback)
}

/// Whether a download row came from this release: the same torrent, or the
/// same listing of the same indexer.
pub(crate) fn row_is_release(
    row: &downloads::Model,
    result: &SearchResult,
    info_hash: Option<&str>,
) -> bool {
    if info_hash.is_some() && download_info_hash(row).as_deref() == info_hash {
        return true;
    }
    let Ok((indexer, guid)) = extract_download_key(row) else {
        return false;
    };
    let (own, fallback) = result_guids(result);
    normalize_indexer(&indexer) == normalize_indexer(&result.indexer)
        && (guid == own || guid == fallback)
}

pub fn info_hash_from_url(url: Option<&str>) -> Option<String> {
    torrent_hash::info_hash_from_url(url?)
}

fn metadata_value<'a>(metadata: &'a Value, key: &str) -> Option<&'a Value> {
    metadata.get(key)
}

pub fn download_metadata(download: &downloads::Model) -> Value {
    download
        .metadata
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or_else(|| Value::Object(serde_json::Map::default()))
}

/// `Blacklists.download_info_hash/1`.
pub fn download_info_hash(download: &downloads::Model) -> Option<String> {
    if let Some(hash) = info_hash_from_url(download.download_url.as_deref()) {
        return Some(hash);
    }
    let metadata = download_metadata(download);
    let client_id = download.download_client_id.as_deref().or_else(|| {
        metadata_value(&metadata, crate::import_history::PAST_CLIENT_ID).and_then(Value::as_str)
    })?;
    let is_hex = client_id.len() == 40 && client_id.bytes().all(|b| b.is_ascii_hexdigit());
    is_hex.then(|| client_id.to_ascii_lowercase())
}

/// `Blacklists.extract_key/1`.
pub fn extract_download_key(download: &downloads::Model) -> Result<(String, String), &'static str> {
    let metadata = download_metadata(download);
    let indexer = download
        .indexer
        .as_deref()
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            metadata_value(&metadata, "indexer")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        });
    let guid = metadata_value(&metadata, "guid")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    let Some(indexer) = indexer else {
        return Err("no_indexer");
    };
    let Some(guid) = guid else {
        return Err("no_guid");
    };
    Ok((indexer, guid))
}

/// `Blacklists.download_ban_opts/1`.
pub fn download_ban_opts(download: &downloads::Model) -> BanOptions {
    let metadata = download_metadata(download);
    let indexer = download
        .indexer
        .as_deref()
        .or_else(|| metadata_value(&metadata, "indexer").and_then(Value::as_str));
    let size = metadata_value(&metadata, "size").and_then(Value::as_i64);
    BanOptions {
        info_hash: download_info_hash(download),
        fallback_guid: Some(fallback_guid(indexer, Some(&download.title), size)),
        ..BanOptions::default()
    }
}

impl Downloads {
    fn resolve_expiry(&self, opts: &BanOptions) -> Option<DateTime<Utc>> {
        if let Some(explicit) = &opts.expires_at {
            *explicit
        } else {
            let days = opts
                .ttl_days
                .unwrap_or_else(|| release_blacklist_default_ttl_days(&self.config.current()));
            Some(self.now() + chrono::Duration::days(days))
        }
    }

    /// `Blacklists.add/5`: insert or upsert on `(indexer, guid)`.
    pub async fn add_blacklist(
        &self,
        indexer: &str,
        guid: &str,
        title: &str,
        failure_reason: &str,
        opts: &BanOptions,
    ) -> Result<ReleaseBlacklistView, DownloadsError> {
        check_reason(failure_reason)?;
        self.write_ban(indexer, guid, title, failure_reason, opts, false)
            .await
    }

    /// Writes the ban of `(indexer, guid)` in one transaction. With
    /// `keep_longer`, an active ban that lasts at least as long stays as it is,
    /// so nothing automatic shortens the one an admin made permanent.
    async fn write_ban(
        &self,
        indexer: &str,
        guid: &str,
        title: &str,
        failure_reason: &str,
        opts: &BanOptions,
        keep_longer: bool,
    ) -> Result<ReleaseBlacklistView, DownloadsError> {
        if indexer.trim().is_empty() {
            return Err(DownloadsError::invalid("indexer can't be blank"));
        }
        if guid.trim().is_empty() {
            return Err(DownloadsError::invalid("guid can't be blank"));
        }
        let indexer = normalize_indexer(indexer);
        let info_hash = opts.info_hash.as_deref().map(normalize_info_hash);
        let fallback = opts
            .fallback_guid
            .as_deref()
            .filter(|v| !v.is_empty() && *v != guid)
            .map(str::to_owned);
        let now = self.now();
        let expires_at = self.resolve_expiry(opts);
        let lock = self.db.backend() == mydia_db::Backend::Postgres;
        let query = release_blacklist::Entity::find()
            .filter(release_blacklist::Column::Indexer.eq(&indexer))
            .filter(release_blacklist::Column::Guid.eq(guid));
        let query = if lock { query.lock_exclusive() } else { query };
        let mut active = release_blacklist::ActiveModel {
            id: NotSet,
            indexer: Set(indexer),
            guid: Set(guid.to_owned()),
            title: Set(title.to_owned()),
            failure_reason: Set(failure_reason.to_owned()),
            expires_at: Set(expires_at.map(UtcMicros::new)),
            inserted_at: Set(UtcMicros::new(now)),
            info_hash: info_hash.map_or(NotSet, |hash| Set(Some(hash))),
            fallback_guid: fallback.map_or(NotSet, |guid| Set(Some(guid))),
        };
        let written: release_blacklist::Model = self
            .db
            .write_txn_with(|txn| {
                Box::pin(async move {
                    let Some(row) = query.one(txn).await? else {
                        active.id = Set(DbUuid(Uuid::new_v4()));
                        return Ok::<_, DownloadsError>(active.insert(txn).await?);
                    };
                    let lasts_longer = match (row.expires_at.as_ref(), expires_at) {
                        (None, _) => true,
                        (Some(_), None) => false,
                        (Some(old), Some(new)) => old.get() > now && old.get() >= new,
                    };
                    // Lifted by an admin while the refusal was being decided.
                    let lifted = row.failure_reason == UNBLOCKED
                        && matches!(&active.failure_reason, Set(new) if new == ONLY_EXTRAS);
                    if keep_longer && (lasts_longer || lifted) {
                        return Ok(row);
                    }
                    active.id = Set(row.id);
                    Ok(active.update(txn).await?)
                })
            })
            .await?;
        ReleaseBlacklistView::try_from(written)
    }

    /// Bans a search result under its own key and info hash. A failed write is
    /// logged and ignored: the grab is refused either way. `opts` carries the
    /// expiry only.
    pub(crate) async fn ban_result(
        &self,
        result: &SearchResult,
        info_hash: Option<String>,
        failure_reason: &str,
        opts: BanOptions,
    ) {
        let (guid, fallback) = result_guids(result);
        let opts = BanOptions {
            info_hash,
            fallback_guid: Some(fallback),
            ..opts
        };
        if let Err(error) = self
            .write_ban(
                &result.indexer,
                &guid,
                &result.title,
                failure_reason,
                &opts,
                true,
            )
            .await
        {
            tracing::warn!(
                indexer = %result.indexer,
                title = %result.title,
                %error,
                "Could not blacklist release"
            );
        }
    }

    /// `Blacklists.blacklisted?/2`: active ban for normalized `(indexer, guid)`,
    /// matching either `guid` or `fallback_guid`.
    pub async fn is_blacklisted(&self, indexer: &str, guid: &str) -> Result<bool, DownloadsError> {
        let indexer = normalize_indexer(indexer);
        let now = self.now();
        let rows = release_blacklist::Entity::find()
            .filter(release_blacklist::Column::Indexer.eq(indexer))
            .all(self.db.conn())
            .await?;
        Ok(rows.iter().any(|row| {
            let active = row.expires_at.as_ref().is_none_or(|at| at.get() > now);
            active && (row.guid == guid || row.fallback_guid.as_deref() == Some(guid))
        }))
    }

    /// `Blacklists.active_by_info_hash/1`: the longest-lived active ban on the
    /// torrent hash (forever wins).
    pub async fn active_blacklist_by_info_hash(
        &self,
        info_hash: &str,
    ) -> Result<Option<ReleaseBlacklistView>, DownloadsError> {
        let normalized = normalize_info_hash(info_hash);
        let now = self.now();
        let rows = release_blacklist::Entity::find()
            .filter(release_blacklist::Column::InfoHash.eq(&normalized))
            .all(self.db.conn())
            .await?;
        let best = rows
            .into_iter()
            .filter(|row| row.expires_at.as_ref().is_none_or(|at| at.get() > now))
            .max_by(|a, b| match (&a.expires_at, &b.expires_at) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => a.get().cmp(&b.get()),
            });
        best.map(ReleaseBlacklistView::try_from).transpose()
    }

    /// `Blacklists.list/1`, newest first.
    pub async fn list_blacklist(
        &self,
        failure_reason: Option<&str>,
        limit: u64,
        offset: u64,
    ) -> Result<Vec<ReleaseBlacklistView>, DownloadsError> {
        let mut query = release_blacklist::Entity::find()
            .filter(release_blacklist::Column::FailureReason.ne(UNBLOCKED))
            .order_by_desc(release_blacklist::Column::InsertedAt);
        if let Some(reason) = failure_reason.filter(|r| !r.is_empty()) {
            query = query.filter(release_blacklist::Column::FailureReason.eq(reason));
        }
        let rows = query
            .limit(limit)
            .offset(offset)
            .all(self.db.conn())
            .await?;
        rows.into_iter()
            .map(ReleaseBlacklistView::try_from)
            .collect()
    }

    /// `Blacklists.count/1`.
    pub async fn count_blacklist(
        &self,
        failure_reason: Option<&str>,
    ) -> Result<u64, DownloadsError> {
        let mut query = release_blacklist::Entity::find()
            .filter(release_blacklist::Column::FailureReason.ne(UNBLOCKED));
        if let Some(reason) = failure_reason.filter(|r| !r.is_empty()) {
            query = query.filter(release_blacklist::Column::FailureReason.eq(reason));
        }
        Ok(query.count(self.db.conn()).await?)
    }

    /// `Blacklists.list_failure_reasons/0`.
    pub async fn list_blacklist_failure_reasons(&self) -> Result<Vec<String>, DownloadsError> {
        let rows = release_blacklist::Entity::find()
            .filter(release_blacklist::Column::FailureReason.ne(UNBLOCKED))
            .all(self.db.conn())
            .await?;
        let mut reasons: Vec<String> = rows.into_iter().map(|row| row.failure_reason).collect();
        reasons.sort();
        reasons.dedup();
        Ok(reasons)
    }

    /// `Blacklists.remove/1`. A ban a search would write again from what the
    /// library shows leaves an [`UNBLOCKED`] row behind, so that the release is
    /// grabbed once more.
    pub async fn remove_blacklist(&self, id: Uuid) -> Result<(), DownloadsError> {
        let row = release_blacklist::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .filter(|row| row.failure_reason != UNBLOCKED)
            .ok_or_else(|| DownloadsError::not_found("Blacklist row"))?;
        if row.failure_reason == ONLY_EXTRAS {
            let mut active = sea_orm::IntoActiveModel::into_active_model(row);
            active.failure_reason = Set(UNBLOCKED.to_owned());
            active.expires_at = Set(Some(UtcMicros::new(self.now())));
            active.update(self.db.conn()).await?;
        } else {
            release_blacklist::Entity::delete_by_id(DbUuid(id))
                .exec(self.db.conn())
                .await?;
        }
        Ok(())
    }

    /// The rows an admin left by unblocking this release.
    fn unblocked_rows(result: &SearchResult, info_hash: Option<&str>) -> Condition {
        let (guid, fallback) = result_guids(result);
        let listing = Condition::all()
            .add(release_blacklist::Column::Indexer.eq(normalize_indexer(&result.indexer)))
            .add(
                Condition::any()
                    .add(release_blacklist::Column::Guid.is_in([&guid, &fallback]))
                    .add(release_blacklist::Column::FallbackGuid.is_in([&guid, &fallback])),
            );
        let release = Condition::any().add(listing).add_option(
            info_hash.map(|hash| release_blacklist::Column::InfoHash.eq(normalize_info_hash(hash))),
        );
        Condition::all()
            .add(release_blacklist::Column::FailureReason.eq(UNBLOCKED))
            .add(release)
    }

    /// Whether an admin unblocked this release and it was not grabbed since.
    pub(crate) async fn unblocked(
        &self,
        result: &SearchResult,
        info_hash: Option<&str>,
    ) -> Result<bool, DownloadsError> {
        let found = release_blacklist::Entity::find()
            .filter(Self::unblocked_rows(result, info_hash))
            .one(self.db.conn())
            .await?;
        Ok(found.is_some())
    }

    /// The release was grabbed: from now on its outcome counts again.
    pub(crate) async fn use_up_unblock(&self, result: &SearchResult, download: &downloads::Model) {
        let info_hash = download_info_hash(download);
        if let Err(error) = release_blacklist::Entity::delete_many()
            .filter(Self::unblocked_rows(result, info_hash.as_deref()))
            .exec(self.db.conn())
            .await
        {
            tracing::warn!(title = %result.title, %error, "Could not clear a release's unblock");
        }
    }

    /// `Blacklists.block_forever/1`: clear `expires_at`.
    pub async fn block_blacklist_forever(
        &self,
        id: Uuid,
    ) -> Result<ReleaseBlacklistView, DownloadsError> {
        let missing = || DownloadsError::not_found("Blacklist row");
        // In one statement, so an unblock at the same moment is not undone.
        let changed = release_blacklist::Entity::update_many()
            .col_expr(
                release_blacklist::Column::ExpiresAt,
                sea_orm::sea_query::Expr::value(None::<UtcMicros>),
            )
            .filter(release_blacklist::Column::Id.eq(DbUuid(id)))
            .filter(release_blacklist::Column::FailureReason.ne(UNBLOCKED))
            .exec(self.db.conn())
            .await?;
        if changed.rows_affected == 0 {
            return Err(missing());
        }
        let updated = release_blacklist::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or_else(missing)?;
        ReleaseBlacklistView::try_from(updated)
    }

    /// `Blacklists.cleanup_expired/0`: deletes rows whose expiry has passed.
    pub async fn cleanup_expired_blacklist(&self) -> Result<u64, DownloadsError> {
        let now = self.now();
        let rows = release_blacklist::Entity::find()
            .filter(release_blacklist::Column::FailureReason.ne(UNBLOCKED))
            .all(self.db.conn())
            .await?;
        let mut deleted = 0u64;
        for row in rows {
            if row.expires_at.as_ref().is_some_and(|at| at.get() <= now) {
                // Only as it was read: it may be unblocked or renewed by now.
                let result = release_blacklist::Entity::delete_by_id(row.id)
                    .filter(release_blacklist::Column::FailureReason.eq(row.failure_reason))
                    .filter(release_blacklist::Column::ExpiresAt.eq(row.expires_at))
                    .exec(self.db.conn())
                    .await?;
                deleted += result.rows_affected;
            }
        }
        Ok(deleted)
    }

    /// Best-effort `Queue.blacklist_release/2`: inserts the download's
    /// `(indexer, guid)` ban; no key or a failed write is logged and ignored.
    pub async fn blacklist_download(
        &self,
        download: &downloads::Model,
        failure_reason: &str,
        ttl_days: Option<i64>,
    ) {
        let Ok((indexer, guid)) = extract_download_key(download) else {
            return;
        };
        let mut opts = download_ban_opts(download);
        opts.ttl_days = ttl_days;
        if let Err(error) = self
            .write_ban(
                &indexer,
                &guid,
                &download.title,
                failure_reason,
                &opts,
                true,
            )
            .await
        {
            tracing::warn!(
                download_id = %download.id.0,
                error = %error,
                "Rejecting release but the blacklist write failed"
            );
        }
    }
}

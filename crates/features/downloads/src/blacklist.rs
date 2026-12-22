//! Release blacklist service and helpers (`Mydia.Downloads.Blacklists`,
//! `Mydia.Downloads.ReleaseBlacklist`).

use chrono::{DateTime, Utc};
use mydia_db::types::{DbUuid, UtcMicros};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, PaginatorTrait as _,
    QueryFilter as _, QueryOrder as _, QuerySelect as _, Set,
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

/// `Blacklists.release_guid/1`: the result's own guid, else the fallback.
pub fn release_guid(result: &Value) -> String {
    if let Some(guid) = result.get("guid").and_then(Value::as_str)
        && !guid.is_empty()
    {
        return guid.to_owned();
    }
    fallback_guid(
        result.get("indexer").and_then(Value::as_str),
        result.get("title").and_then(Value::as_str),
        result.get("size").and_then(Value::as_i64),
    )
}

/// `Blacklists.release_guids/1`: primary guid plus the legacy fallback.
pub fn release_guids(result: &Value) -> Vec<String> {
    let primary = release_guid(result);
    let legacy = fallback_guid(
        result.get("indexer").and_then(Value::as_str),
        result.get("title").and_then(Value::as_str),
        result.get("size").and_then(Value::as_i64),
    );
    if legacy == primary {
        vec![primary]
    } else {
        vec![primary, legacy]
    }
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
    let client_id = download.download_client_id.as_deref()?;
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
    #[allow(
        clippy::too_many_arguments,
        reason = "mirrors Elixir Blacklists.add/5 options"
    )]
    pub async fn add_blacklist(
        &self,
        indexer: &str,
        guid: &str,
        title: &str,
        failure_reason: &str,
        opts: &BanOptions,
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
        let existing = release_blacklist::Entity::find()
            .filter(release_blacklist::Column::Indexer.eq(&indexer))
            .filter(release_blacklist::Column::Guid.eq(guid))
            .one(self.db.conn())
            .await?;
        if let Some(row) = existing {
            let mut active = sea_orm::IntoActiveModel::into_active_model(row);
            active.title = Set(title.to_owned());
            active.failure_reason = Set(failure_reason.to_owned());
            active.expires_at = Set(expires_at.map(UtcMicros::new));
            active.inserted_at = Set(UtcMicros::new(now));
            if let Some(info_hash) = info_hash {
                active.info_hash = Set(Some(info_hash));
            }
            if let Some(fallback) = fallback {
                active.fallback_guid = Set(Some(fallback));
            }
            let updated = active.update(self.db.conn()).await?;
            return ReleaseBlacklistView::try_from(updated);
        }
        let active = release_blacklist::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            indexer: Set(indexer),
            guid: Set(guid.to_owned()),
            title: Set(title.to_owned()),
            failure_reason: Set(failure_reason.to_owned()),
            expires_at: Set(expires_at.map(UtcMicros::new)),
            inserted_at: Set(UtcMicros::new(now)),
            info_hash: Set(info_hash),
            fallback_guid: Set(fallback),
        };
        let inserted = active.insert(self.db.conn()).await?;
        ReleaseBlacklistView::try_from(inserted)
    }

    /// `Blacklists.add/4` with default options.
    pub async fn add_blacklist_default(
        &self,
        indexer: &str,
        guid: &str,
        title: &str,
        failure_reason: &str,
    ) -> Result<ReleaseBlacklistView, DownloadsError> {
        self.add_blacklist(indexer, guid, title, failure_reason, &BanOptions::default())
            .await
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
        let active: Vec<_> = rows
            .into_iter()
            .filter(|row| row.expires_at.as_ref().is_none_or(|at| at.get() > now))
            .collect();
        let best = active
            .into_iter()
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
        let mut query =
            release_blacklist::Entity::find().order_by_desc(release_blacklist::Column::InsertedAt);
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
        let mut query = release_blacklist::Entity::find();
        if let Some(reason) = failure_reason.filter(|r| !r.is_empty()) {
            query = query.filter(release_blacklist::Column::FailureReason.eq(reason));
        }
        Ok(query.count(self.db.conn()).await?)
    }

    /// `Blacklists.list_failure_reasons/0`.
    pub async fn list_blacklist_failure_reasons(&self) -> Result<Vec<String>, DownloadsError> {
        let rows = release_blacklist::Entity::find()
            .all(self.db.conn())
            .await?;
        let mut reasons: Vec<String> = rows.into_iter().map(|row| row.failure_reason).collect();
        reasons.sort();
        reasons.dedup();
        Ok(reasons)
    }

    /// `Blacklists.get!/1`.
    pub async fn get_blacklist(&self, id: Uuid) -> Result<ReleaseBlacklistView, DownloadsError> {
        let row = release_blacklist::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or_else(|| DownloadsError::not_found("Blacklist row"))?;
        ReleaseBlacklistView::try_from(row)
    }

    /// `Blacklists.remove/1`.
    pub async fn remove_blacklist(&self, id: Uuid) -> Result<(), DownloadsError> {
        let result = release_blacklist::Entity::delete_by_id(DbUuid(id))
            .exec(self.db.conn())
            .await?;
        if result.rows_affected == 0 {
            return Err(DownloadsError::not_found("Blacklist row"));
        }
        Ok(())
    }

    /// `Blacklists.block_forever/1`: clear `expires_at`.
    pub async fn block_blacklist_forever(
        &self,
        id: Uuid,
    ) -> Result<ReleaseBlacklistView, DownloadsError> {
        let row = release_blacklist::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or_else(|| DownloadsError::not_found("Blacklist row"))?;
        let mut active = sea_orm::IntoActiveModel::into_active_model(row);
        active.expires_at = Set(None);
        let updated = active.update(self.db.conn()).await?;
        ReleaseBlacklistView::try_from(updated)
    }

    /// `Blacklists.cleanup_expired/0`: deletes rows whose expiry has passed.
    pub async fn cleanup_expired_blacklist(&self) -> Result<u64, DownloadsError> {
        let now = self.now();
        let rows = release_blacklist::Entity::find()
            .all(self.db.conn())
            .await?;
        let mut deleted = 0u64;
        for row in rows {
            if row.expires_at.as_ref().is_some_and(|at| at.get() <= now) {
                let result = release_blacklist::Entity::delete_by_id(row.id)
                    .exec(self.db.conn())
                    .await?;
                deleted += result.rows_affected;
            }
        }
        Ok(deleted)
    }

    /// Rejects blacklisted results (`Blacklists.reject_blacklisted/2`),
    /// matching `(indexer, guid)`/fallback and magnet infohash. Results are
    /// expected to carry `indexer`, `guid`/`title`/`size`, `download_url`.
    pub async fn reject_blacklisted(
        &self,
        results: Vec<Value>,
    ) -> Result<Vec<Value>, DownloadsError> {
        let mut out = Vec::with_capacity(results.len());
        for result in results {
            let indexer = result.get("indexer").and_then(Value::as_str);
            let Some(indexer) = indexer.filter(|v| !v.is_empty()) else {
                out.push(result);
                continue;
            };
            let keys = release_guids(&result);
            let mut banned = false;
            for guid in &keys {
                if self.is_blacklisted(indexer, guid).await? {
                    banned = true;
                    break;
                }
            }
            if !banned
                && let Some(hash) =
                    info_hash_from_url(result.get("download_url").and_then(Value::as_str))
                && self.active_blacklist_by_info_hash(&hash).await?.is_some()
            {
                banned = true;
            }
            if !banned {
                out.push(result);
            }
        }
        Ok(out)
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
            .add_blacklist(&indexer, &guid, &download.title, failure_reason, &opts)
            .await
        {
            tracing::warn!(
                download_id = %download.id.0,
                error = %error,
                "Rejecting release but the blacklist write failed"
            );
        }
    }

    /// Redacted guid for logs.
    pub fn redact_guid(guid: &str) -> String {
        helpers::redact_url(guid)
    }
}

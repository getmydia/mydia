//! API keys owned by a user (`Mydia.Accounts` API key functions and the
//! state/scope rules of `MydiaWeb.AdminApiKeysLive`). Every function is
//! scoped to the owner: another user's key is `NotFound`.

use std::fmt;

use chrono::{DateTime, TimeDelta, Utc};
use mydia_db::types::{DbUuid, TextArray, UtcSeconds};
use sea_orm::ActiveValue::Set;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, QueryOrder as _,
};
use uuid::Uuid;

use crate::authn::ARGON2_PERMITS;
use crate::crypto::api_key;
use crate::entities::api_keys;
use crate::users::BLANK;
use crate::{Accounts, AccountsError};

const EXPIRY_DAYS: [u32; 3] = [30, 90, 365];
const MAX_NAME_CHARS: usize = 100;
/// `ApiKey`'s `@valid_permissions` (`Mydia.Accounts.ApiKey`).
const VALID_PERMISSIONS: [&str; 3] = ["read", "write", "admin"];

/// Where a key is in its life (`AdminApiKeysLive.Components.state/1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKeyState {
    Active,
    Revoked,
    Expired,
}

/// An API key as listed. The secret and its hash are never included.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKeyInfo {
    pub id: Uuid,
    pub name: String,
    pub key_prefix: Option<String>,
    pub permissions: Vec<String>,
    pub state: ApiKeyState,
    pub inserted_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl fmt::Debug for ApiKeyInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiKeyInfo")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl ApiKeyInfo {
    /// True for the Library API scope: the `admin` permission.
    pub fn is_library_scope(&self) -> bool {
        self.permissions.iter().any(|p| p == "admin")
    }
}

fn check_name(name: &str) -> Result<(), AccountsError> {
    if name.trim().is_empty() {
        return Err(AccountsError::invalid("name", BLANK));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(AccountsError::invalid(
            "name",
            "should be at most 100 character(s)",
        ));
    }
    Ok(())
}

fn check_permissions(permissions: &[String]) -> Result<(), AccountsError> {
    let invalid: Vec<&str> = permissions
        .iter()
        .map(String::as_str)
        .filter(|permission| !VALID_PERMISSIONS.contains(permission))
        .collect();
    if invalid.is_empty() {
        return Ok(());
    }
    // Elixir's `inspect/1` of the invalid list: `["foo", "bar"]`.
    Err(AccountsError::invalid(
        "permissions",
        format!("contains invalid permissions: {invalid:?}"),
    ))
}

fn to_info(row: api_keys::Model, now: DateTime<Utc>) -> ApiKeyInfo {
    let expires_at = row.expires_at.map(UtcSeconds::get);
    let state = if row.revoked_at.is_some() {
        ApiKeyState::Revoked
    } else if expires_at.is_some_and(|at| now >= at) {
        ApiKeyState::Expired
    } else {
        ApiKeyState::Active
    };
    ApiKeyInfo {
        id: row.id.0,
        name: row.name,
        key_prefix: row.key_prefix,
        permissions: row
            .permissions
            .map(TextArray::into_items)
            .unwrap_or_default(),
        state,
        inserted_at: row.inserted_at.get(),
        last_used_at: row.last_used_at.map(UtcSeconds::get),
        expires_at,
        revoked_at: row.revoked_at.map(UtcSeconds::get),
    }
}

impl Accounts {
    /// The owner's keys, newest first.
    pub async fn list_api_keys(&self, owner: Uuid) -> Result<Vec<ApiKeyInfo>, AccountsError> {
        let now = self.clock.now();
        Ok(api_keys::Entity::find()
            .filter(api_keys::Column::UserId.eq(DbUuid(owner)))
            .order_by_desc(api_keys::Column::InsertedAt)
            .order_by_desc(api_keys::Column::Id)
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(|row| to_info(row, now))
            .collect())
    }

    /// Creates a Library API key (`permissions = ["admin"]`) for `owner`.
    /// `expires_in_days` is `None` (never) or 30, 90 or 365. Returns the key
    /// and its plain text, which is not stored and is shown once. Hashing
    /// (Argon2, 64 MiB) runs off the async runtime under the process-wide
    /// Argon2 permits.
    pub async fn create_api_key(
        &self,
        owner: Uuid,
        name: &str,
        expires_in_days: Option<u32>,
    ) -> Result<(ApiKeyInfo, String), AccountsError> {
        check_name(name)?;
        if let Some(days) = expires_in_days
            && !EXPIRY_DAYS.contains(&days)
        {
            return Err(AccountsError::invalid("expires_in_days", "is invalid"));
        }
        let expires_at = expires_in_days
            .map(|days| UtcSeconds::new(self.now().get() + TimeDelta::days(i64::from(days))));
        self.insert_api_key(owner, name, vec!["admin".to_owned()], expires_at)
            .await
    }

    /// Creates a key with the given `permissions` and expiry, for the
    /// player's `createApiKey`, which takes both from the caller. Name rules
    /// as [`Accounts::create_api_key`]; permissions must be `read`, `write`
    /// or `admin` (`ApiKey.changeset/2`).
    pub async fn create_api_key_with(
        &self,
        owner: Uuid,
        name: &str,
        permissions: Vec<String>,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<(ApiKeyInfo, String), AccountsError> {
        check_name(name)?;
        self.insert_api_key(owner, name, permissions, expires_at.map(UtcSeconds::new))
            .await
    }

    /// The owner of key `id`, whoever that is.
    pub async fn api_key_owner(&self, id: Uuid) -> Result<Option<Uuid>, AccountsError> {
        Ok(api_keys::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .map(|row| row.user_id.0))
    }

    async fn insert_api_key(
        &self,
        owner: Uuid,
        name: &str,
        permissions: Vec<String>,
        expires_at: Option<UtcSeconds>,
    ) -> Result<(ApiKeyInfo, String), AccountsError> {
        check_permissions(&permissions)?;
        let (plain, prefix) = api_key::generate();
        let hash = {
            let _permit = ARGON2_PERMITS
                .acquire()
                .await
                .map_err(|err| AccountsError::Hash(err.to_string()))?;
            let plain = plain.clone();
            tokio::task::spawn_blocking(move || api_key::hash(&plain))
                .await
                .map_err(|err| AccountsError::Hash(err.to_string()))?
        };
        let now = self.now();
        let row = api_keys::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            user_id: Set(DbUuid(owner)),
            name: Set(name.to_owned()),
            key_hash: Set(hash),
            last_used_at: Set(None),
            expires_at: Set(expires_at),
            inserted_at: Set(now),
            key_prefix: Set(Some(prefix)),
            revoked_at: Set(None),
            permissions: Set(Some(TextArray::new(permissions))),
        }
        .insert(self.db.conn())
        .await?;
        Ok((to_info(row, now.get()), plain))
    }

    async fn owned_key(&self, owner: Uuid, id: Uuid) -> Result<api_keys::Model, AccountsError> {
        api_keys::Entity::find_by_id(DbUuid(id))
            .filter(api_keys::Column::UserId.eq(DbUuid(owner)))
            .one(self.db.conn())
            .await?
            .ok_or(AccountsError::NotFound)
    }

    /// Revokes the owner's key; it stays listed as revoked. Revoking again
    /// keeps the first revocation time.
    pub async fn revoke_api_key(&self, owner: Uuid, id: Uuid) -> Result<ApiKeyInfo, AccountsError> {
        let row = self.owned_key(owner, id).await?;
        let now = self.now();
        let row = if row.revoked_at.is_some() {
            row
        } else {
            let mut active = row.into_active_model();
            active.revoked_at = Set(Some(now));
            active.update(self.db.conn()).await?
        };
        Ok(to_info(row, now.get()))
    }

    /// Deletes the owner's key.
    pub async fn delete_api_key(&self, owner: Uuid, id: Uuid) -> Result<(), AccountsError> {
        let deleted = api_keys::Entity::delete_many()
            .filter(api_keys::Column::Id.eq(DbUuid(id)))
            .filter(api_keys::Column::UserId.eq(DbUuid(owner)))
            .exec(self.db.conn())
            .await?;
        if deleted.rows_affected == 0 {
            return Err(AccountsError::NotFound);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;

    use super::*;

    fn row(expires_in: Option<i64>, revoked: bool, permissions: &[&str]) -> api_keys::Model {
        let at = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        api_keys::Model {
            id: DbUuid(Uuid::nil()),
            user_id: DbUuid(Uuid::nil()),
            name: "k".to_owned(),
            key_hash: "hash".to_owned(),
            last_used_at: None,
            expires_at: expires_in.map(|s| UtcSeconds::new(at + TimeDelta::seconds(s))),
            inserted_at: UtcSeconds::new(at),
            key_prefix: None,
            revoked_at: revoked.then(|| UtcSeconds::new(at)),
            permissions: Some(TextArray::new(
                permissions.iter().map(|p| (*p).to_owned()).collect(),
            )),
        }
    }

    #[test]
    fn permissions_are_limited_to_the_elixir_set() {
        for valid in [
            &[][..],
            &["read"],
            &["write"],
            &["admin"],
            &["read", "write", "admin"],
        ] {
            let permissions: Vec<String> = valid.iter().map(|p| (*p).to_owned()).collect();
            assert!(check_permissions(&permissions).is_ok(), "{valid:?}");
        }
        let error = check_permissions(&["Admin".to_owned(), "read".to_owned(), "extra".to_owned()])
            .unwrap_err();
        assert!(matches!(
            error,
            AccountsError::Invalid { ref field, ref message }
                if field == "permissions"
                    && message == r#"contains invalid permissions: ["Admin", "extra"]"#
        ));
        let single = check_permissions(&["typo".to_owned()]).unwrap_err();
        assert!(matches!(
            single,
            AccountsError::Invalid { ref message, .. }
                if message == r#"contains invalid permissions: ["typo"]"#
        ));
    }

    #[test]
    fn state_and_scope() {
        let now = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let state = |r| to_info(r, now).state;
        assert_eq!(state(row(None, false, &[])), ApiKeyState::Active);
        assert_eq!(state(row(Some(1), false, &[])), ApiKeyState::Active);
        // A key expires at its `expires_at`.
        assert_eq!(state(row(Some(0), false, &[])), ApiKeyState::Expired);
        assert_eq!(state(row(Some(-5), false, &[])), ApiKeyState::Expired);
        // Revoked wins over expired.
        assert_eq!(state(row(Some(-5), true, &[])), ApiKeyState::Revoked);
        assert!(to_info(row(None, false, &["admin"]), now).is_library_scope());
        assert!(!to_info(row(None, false, &["read", "write"]), now).is_library_scope());
    }
}

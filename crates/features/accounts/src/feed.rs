//! Per-user secret tokens for the iCal feed at `/calendar/feed/:token`
//! (`Mydia.Accounts.CalendarFeeds`).
//!
//! A token is 32 random bytes as url-safe base64 without padding (43
//! characters). Only its lowercase hex SHA-256 is stored, one row per user
//! (`calendar_feed_tokens.user_id` is unique); rotating replaces the hash,
//! which revokes the old URL. The plaintext is returned once.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::TimeDelta;
use mydia_db::types::DbUuid;
use rand::RngCore as _;
use sea_orm::sea_query::{Expr, OnConflict};
use sea_orm::{
    ActiveValue::Set, ColumnTrait as _, EntityTrait as _, PaginatorTrait as _, QueryFilter as _,
};
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;
use uuid::Uuid;

use crate::entities::calendar_feed_tokens as feeds;
use crate::{Accounts, AccountsError};

const TOKEN_BYTES: usize = 32;
/// `@max_token_length`: a valid token is 43 characters.
const MAX_TOKEN_LEN: usize = 128;
/// `@touch_interval_seconds`: `last_used_at` is written at most hourly.
const TOUCH_INTERVAL: TimeDelta = TimeDelta::seconds(3600);

/// Lowercase hex SHA-256 of `text`.
pub(crate) fn sha256_hex(text: &str) -> String {
    use std::fmt::Write as _;
    Sha256::digest(text.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}

fn digest(token: &str) -> String {
    sha256_hex(token)
}

fn new_token() -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

impl Accounts {
    /// Whether the user has a feed token.
    pub async fn calendar_feed_enabled(&self, user_id: Uuid) -> Result<bool, AccountsError> {
        Ok(feeds::Entity::find()
            .filter(feeds::Column::UserId.eq(DbUuid(user_id)))
            .count(self.db.conn())
            .await?
            > 0)
    }

    /// Issues a token only if the user has none, and returns the plaintext;
    /// `Conflict` when they have one, which stays valid
    /// (`CalendarFeeds.create/1`). One create-if-absent statement, so of two
    /// tabs that both ask exactly one gets a token.
    pub async fn create_calendar_feed(&self, user_id: Uuid) -> Result<String, AccountsError> {
        let token = new_token();
        let result = feeds::Entity::insert(self.feed_row(user_id, &token))
            .on_conflict(
                OnConflict::column(feeds::Column::UserId)
                    .do_nothing()
                    .to_owned(),
            )
            .exec_without_returning(self.db.conn())
            .await;
        match result {
            Ok(1..) => Ok(token),
            Ok(0) => Err(AccountsError::Conflict(
                "The calendar feed already has a link".to_owned(),
            )),
            Err(err) if mydia_db::is_foreign_key_violation(&err) => Err(AccountsError::NotFound),
            Err(err) => Err(err.into()),
        }
    }

    fn feed_row(&self, user_id: Uuid, token: &str) -> feeds::ActiveModel {
        let now = self.now();
        feeds::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            user_id: Set(DbUuid(user_id)),
            token_hash: Set(digest(token)),
            last_used_at: Set(None),
            inserted_at: Set(now),
            updated_at: Set(now),
        }
    }

    /// Issues a new token, replacing any existing one, and returns the
    /// plaintext (`CalendarFeeds.rotate/1`).
    pub async fn rotate_calendar_feed(&self, user_id: Uuid) -> Result<String, AccountsError> {
        let token = new_token();
        let result = feeds::Entity::insert(self.feed_row(user_id, &token))
            .on_conflict(
                OnConflict::column(feeds::Column::UserId)
                    .update_columns([
                        feeds::Column::TokenHash,
                        feeds::Column::LastUsedAt,
                        feeds::Column::UpdatedAt,
                    ])
                    .to_owned(),
            )
            .exec_without_returning(self.db.conn())
            .await;
        match result {
            Ok(_) => Ok(token),
            Err(err) if mydia_db::is_foreign_key_violation(&err) => Err(AccountsError::NotFound),
            Err(err) => Err(err.into()),
        }
    }

    /// Deletes the user's token, so the feed URL stops working.
    pub async fn revoke_calendar_feed(&self, user_id: Uuid) -> Result<(), AccountsError> {
        feeds::Entity::delete_many()
            .filter(feeds::Column::UserId.eq(DbUuid(user_id)))
            .exec(self.db.conn())
            .await?;
        Ok(())
    }

    /// The owner of `token` (a trailing `.ics` is ignored), if any. Stamps
    /// `last_used_at` at most hourly, matching on the verified hash so a
    /// concurrent rotation's new row is never stamped.
    pub async fn verify_calendar_feed(&self, token: &str) -> Result<Option<Uuid>, AccountsError> {
        let token = token.strip_suffix(".ics").unwrap_or(token);
        if token.is_empty() || token.len() > MAX_TOKEN_LEN {
            return Ok(None);
        }
        let hash = digest(token);
        let Some(row) = feeds::Entity::find()
            .filter(feeds::Column::TokenHash.eq(hash.as_str()))
            .one(self.db.conn())
            .await?
        else {
            return Ok(None);
        };
        if !bool::from(row.token_hash.as_bytes().ct_eq(hash.as_bytes())) {
            return Ok(None);
        }
        let now = self.now();
        if row
            .last_used_at
            .is_none_or(|used| now.get() - used.get() > TOUCH_INTERVAL)
        {
            feeds::Entity::update_many()
                .col_expr(feeds::Column::LastUsedAt, Expr::value(now))
                .filter(feeds::Column::Id.eq(row.id))
                .filter(feeds::Column::TokenHash.eq(hash.as_str()))
                .exec(self.db.conn())
                .await?;
        }
        Ok(Some(row.user_id.0))
    }
}

#[cfg(test)]
mod tests {
    use super::{digest, new_token};

    #[test]
    fn tokens_are_43_url_safe_characters_and_digests_lower_hex() {
        let token = new_token();
        assert_eq!(token.len(), 43);
        assert!(
            token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_eq!(
            digest("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}

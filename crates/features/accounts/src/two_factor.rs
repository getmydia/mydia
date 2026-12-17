//! TOTP two-factor enrolment and recovery codes (`Mydia.Accounts.Totp` setup
//! flows used by the profile page).

use mydia_db::types::{DbUuid, UtcSeconds};
use rand::RngCore as _;
use sea_orm::{
    ActiveModelTrait as _, ActiveValue::Set, ColumnTrait as _, EntityTrait as _,
    IntoActiveModel as _, QueryFilter as _,
};
use uuid::Uuid;

use crate::crypto::password;
use crate::crypto::totp;
use crate::entities::{user_recovery_codes, users};
use crate::{Accounts, AccountsError};

const RECOVERY_CODE_COUNT: usize = 10;
const RECOVERY_ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";

/// What the setup step returns: the base32 secret and its `otpauth://` URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TotpEnrolment {
    pub secret: String,
    pub otpauth_uri: String,
}

fn generate_recovery_code() -> String {
    let mut bytes = [0u8; 10];
    rand::rng().fill_bytes(&mut bytes);
    bytes
        .iter()
        .map(|b| RECOVERY_ALPHABET[usize::from(b & 31)] as char)
        .collect()
}

fn generate_recovery_codes() -> Vec<String> {
    (0..RECOVERY_CODE_COUNT)
        .map(|_| generate_recovery_code())
        .collect()
}

/// Formats a normalized code as the profile shows it (`xxxxx-xxxxx`).
pub fn format_recovery_code(code: &str) -> String {
    if code.len() == 10 {
        format!("{}-{}", &code[..5], &code[5..])
    } else {
        code.to_owned()
    }
}

async fn hash_recovery_codes(codes: Vec<String>) -> Result<Vec<String>, AccountsError> {
    tokio::task::spawn_blocking(move || {
        codes
            .into_iter()
            .map(|code| password::hash(&code))
            .collect::<Result<Vec<String>, AccountsError>>()
    })
    .await
    .map_err(|err| AccountsError::Hash(err.to_string()))?
}

impl Accounts {
    /// Generates a fresh TOTP secret, stores it encrypted but not yet enabled
    /// (`totp_enabled_at` is cleared until a code is confirmed).
    pub async fn start_totp_enrolment(
        &self,
        user_id: Uuid,
        secret_key_base: &str,
    ) -> Result<TotpEnrolment, AccountsError> {
        let user = users::Entity::find_by_id(DbUuid(user_id))
            .one(self.db.conn())
            .await?
            .ok_or(AccountsError::NotFound)?;
        let secret = totp::generate_secret();
        let encrypted = totp::encrypt_secret(&secret, secret_key_base)
            .ok_or_else(|| AccountsError::Hash("could not encrypt totp secret".to_owned()))?;
        let account = user_account(&user);
        let now = self.now();
        let mut active = user.into_active_model();
        active.totp_secret_encrypted = Set(Some(encrypted));
        active.totp_enabled_at = Set(None);
        active.totp_last_used_at = Set(None);
        active.updated_at = Set(now);
        active.update(self.db.conn()).await?;

        let secret = totp::base32_encode(&secret);
        let label = account.replace(' ', "%20");
        let otpauth_uri = format!(
            "otpauth://totp/Mydia:{label}?secret={secret}&issuer=Mydia&algorithm=SHA1&digits=6&period=30"
        );
        Ok(TotpEnrolment {
            secret,
            otpauth_uri,
        })
    }

    /// Confirms enrolment with a current TOTP code, enables TOTP and replaces
    /// the account's recovery codes. Returns the new codes once.
    pub async fn confirm_totp_enrolment(
        &self,
        user_id: Uuid,
        code: &str,
        secret_key_base: &str,
    ) -> Result<Vec<String>, AccountsError> {
        let user = users::Entity::find_by_id(DbUuid(user_id))
            .one(self.db.conn())
            .await?
            .ok_or(AccountsError::NotFound)?;
        let encrypted = user
            .totp_secret_encrypted
            .as_deref()
            .ok_or_else(|| AccountsError::invalid("", "Start two-factor setup first"))?;
        let secret = totp::decrypt_secret(encrypted, secret_key_base)
            .ok_or_else(|| AccountsError::invalid("code", "Invalid code"))?;
        let totp::Code::Totp(code) = totp::normalize(code) else {
            return Err(AccountsError::invalid("code", "Invalid code"));
        };
        let now = self.clock.now();
        let step = totp::check(&secret, &code, None, now)
            .ok_or_else(|| AccountsError::invalid("code", "Invalid code"))?;

        let codes = generate_recovery_codes();
        let hashes = hash_recovery_codes(codes.clone()).await?;
        let now_secs = UtcSeconds::new(now);
        let step_secs = UtcSeconds::new(step);
        self.txn(move |txn| {
            Box::pin(async move {
                let Some(user) = users::Entity::find_by_id(DbUuid(user_id)).one(txn).await? else {
                    return Ok(Err(AccountsError::NotFound));
                };
                let mut active = user.into_active_model();
                active.totp_enabled_at = Set(Some(now_secs));
                active.totp_last_used_at = Set(Some(step_secs));
                active.updated_at = Set(now_secs);
                active.update(txn).await?;
                replace_recovery_codes(txn, user_id, hashes, now_secs).await?;
                Ok(Ok(()))
            })
        })
        .await?;
        Ok(codes
            .iter()
            .map(|code| format_recovery_code(code))
            .collect())
    }

    /// Replaces the account's recovery codes (requires TOTP enabled) and
    /// returns the new plain codes once.
    pub async fn regenerate_recovery_codes(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<String>, AccountsError> {
        let user = users::Entity::find_by_id(DbUuid(user_id))
            .one(self.db.conn())
            .await?
            .ok_or(AccountsError::NotFound)?;
        if user.totp_enabled_at.is_none() {
            return Err(AccountsError::invalid(
                "",
                "Two-factor authentication is not enabled",
            ));
        }
        let codes = generate_recovery_codes();
        let hashes = hash_recovery_codes(codes.clone()).await?;
        let now = self.now();
        self.txn(move |txn| {
            Box::pin(async move {
                replace_recovery_codes(txn, user_id, hashes, now).await?;
                Ok(Ok(()))
            })
        })
        .await?;
        Ok(codes
            .iter()
            .map(|code| format_recovery_code(code))
            .collect())
    }

    /// Turns TOTP off and deletes the account's recovery codes (passkeys are
    /// left alone).
    pub async fn disable_totp(&self, user_id: Uuid) -> Result<(), AccountsError> {
        let now = self.now();
        self.txn(move |txn| {
            Box::pin(async move {
                let Some(user) = users::Entity::find_by_id(DbUuid(user_id)).one(txn).await? else {
                    return Ok(Err(AccountsError::NotFound));
                };
                let mut active = user.into_active_model();
                active.totp_secret_encrypted = Set(None);
                active.totp_enabled_at = Set(None);
                active.totp_last_used_at = Set(None);
                active.updated_at = Set(now);
                active.update(txn).await?;
                user_recovery_codes::Entity::delete_many()
                    .filter(user_recovery_codes::Column::UserId.eq(DbUuid(user_id)))
                    .exec(txn)
                    .await?;
                Ok(Ok(()))
            })
        })
        .await?;
        Ok(())
    }

    /// Verifies a profile password when the account has one; an account
    /// without a local password succeeds (there is nothing to check).
    pub async fn verify_profile_password(
        &self,
        user_id: Uuid,
        password: Option<&str>,
    ) -> Result<bool, AccountsError> {
        let user = users::Entity::find_by_id(DbUuid(user_id))
            .one(self.db.conn())
            .await?
            .ok_or(AccountsError::NotFound)?;
        if user.password_hash.is_none() {
            return Ok(true);
        }
        let password = password.filter(|p| !p.is_empty()).ok_or_else(|| {
            AccountsError::invalid("current_password", "Current password is incorrect")
        })?;
        Ok(crate::users::verify_password(password.to_owned(), user.password_hash).await)
    }
}

async fn replace_recovery_codes(
    txn: &sea_orm::DatabaseTransaction,
    user_id: Uuid,
    hashes: Vec<String>,
    now: UtcSeconds,
) -> Result<(), mydia_db::DbError> {
    user_recovery_codes::Entity::delete_many()
        .filter(user_recovery_codes::Column::UserId.eq(DbUuid(user_id)))
        .exec(txn)
        .await?;
    for hash in hashes {
        user_recovery_codes::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            user_id: Set(DbUuid(user_id)),
            code_hash: Set(hash),
            used_at: Set(None),
            inserted_at: Set(now),
        }
        .insert(txn)
        .await?;
    }
    Ok(())
}

fn user_account(user: &users::Model) -> String {
    user.username
        .clone()
        .or_else(|| user.email.clone())
        .unwrap_or_else(|| "user".to_owned())
}

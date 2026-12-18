//! TOTP two-factor enrolment and recovery codes (`Mydia.Accounts.Totp` setup
//! flows used by the profile page).

use mydia_db::types::{DbUuid, UtcSeconds};
use rand::RngCore as _;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ActiveValue::Set, ColumnTrait as _, EntityTrait as _, QueryFilter as _,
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
    /// `Accounts.begin_totp_enrollment/1`: generates a fresh TOTP secret and
    /// its `otpauth://` URI, persisting nothing. The caller keeps the secret
    /// until `confirm_totp_enrolment` proves the authenticator has it.
    pub async fn start_totp_enrolment(
        &self,
        user_id: Uuid,
    ) -> Result<TotpEnrolment, AccountsError> {
        let user = users::Entity::find_by_id(DbUuid(user_id))
            .one(self.db.conn())
            .await?
            .ok_or(AccountsError::NotFound)?;
        let secret = totp::generate_secret();
        let secret_base32 = totp::base32_encode(&secret);
        let label = user_account(&user).replace(' ', "%20");
        let otpauth_uri = format!(
            "otpauth://totp/Mydia:{label}?secret={secret_base32}&issuer=Mydia&algorithm=SHA1&digits=6&period=30"
        );
        Ok(TotpEnrolment {
            secret: secret_base32,
            otpauth_uri,
        })
    }

    /// `Accounts.confirm_totp_enrollment/3`: enables TOTP once `code` matches
    /// `secret`, and replaces all recovery codes with a fresh set returned
    /// once. The update is conditional on `totp_enabled_at IS NULL`, so two
    /// concurrent confirmations cannot both replace the secret and codes.
    pub async fn confirm_totp_enrolment(
        &self,
        user_id: Uuid,
        secret: &[u8],
        code: &str,
        secret_key_base: &str,
    ) -> Result<Vec<String>, AccountsError> {
        let totp::Code::Totp(code) = totp::normalize(code) else {
            return Err(AccountsError::invalid("", "Invalid code"));
        };
        let now = self.clock.now();
        let step = totp::check(secret, &code, None, now)
            .ok_or_else(|| AccountsError::invalid("", "Invalid code"))?;

        let encrypted = totp::encrypt_secret(secret, secret_key_base)
            .ok_or_else(|| AccountsError::Hash("could not encrypt totp secret".to_owned()))?;
        let codes = generate_recovery_codes();
        let hashes = hash_recovery_codes(codes.clone()).await?;
        let now_secs = UtcSeconds::new(now);
        let step_secs = UtcSeconds::new(step);
        self.txn(move |txn| {
            Box::pin(async move {
                let updated = users::Entity::update_many()
                    .col_expr(
                        users::Column::TotpSecretEncrypted,
                        Expr::value(Some(encrypted)),
                    )
                    .col_expr(users::Column::TotpEnabledAt, Expr::value(Some(now_secs)))
                    .col_expr(users::Column::TotpLastUsedAt, Expr::value(Some(step_secs)))
                    .col_expr(users::Column::UpdatedAt, Expr::value(now_secs))
                    .filter(users::Column::Id.eq(DbUuid(user_id)))
                    .filter(users::Column::TotpEnabledAt.is_null())
                    .exec(txn)
                    .await?;
                if updated.rows_affected == 0 {
                    let exists = users::Entity::find_by_id(DbUuid(user_id))
                        .one(txn)
                        .await?
                        .is_some();
                    return Ok(Err(if exists {
                        AccountsError::Conflict(
                            "Two-factor authentication is already on.".to_owned(),
                        )
                    } else {
                        AccountsError::NotFound
                    }));
                }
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

    /// `Accounts.regenerate_recovery_codes/2`: replaces the account's recovery
    /// codes after a valid TOTP or recovery code, returning the new plain
    /// codes once.
    pub async fn regenerate_recovery_codes(
        &self,
        user_id: Uuid,
        code: &str,
        secret_key_base: &str,
    ) -> Result<Vec<String>, AccountsError> {
        let user = users::Entity::find_by_id(DbUuid(user_id))
            .one(self.db.conn())
            .await?
            .ok_or(AccountsError::NotFound)?;
        if !self
            .verify_second_factor(&user, code, secret_key_base)
            .await?
        {
            return Err(AccountsError::invalid("", "Invalid code"));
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

    /// `Accounts.disable_totp/3`: turns TOTP off for the account's owner, who
    /// must supply both their password and a current TOTP or recovery code.
    /// Passkeys are left alone.
    pub async fn disable_totp(
        &self,
        user_id: Uuid,
        password: Option<&str>,
        code: &str,
        secret_key_base: &str,
    ) -> Result<(), AccountsError> {
        let user = users::Entity::find_by_id(DbUuid(user_id))
            .one(self.db.conn())
            .await?
            .ok_or(AccountsError::NotFound)?;
        if !crate::users::verify_password(
            password.unwrap_or_default().to_owned(),
            user.password_hash.clone(),
        )
        .await
        {
            return Err(AccountsError::invalid("", "Current password is incorrect"));
        }
        if !self
            .verify_second_factor(&user, code, secret_key_base)
            .await?
        {
            return Err(AccountsError::invalid("", "Invalid code"));
        }
        let now = self.now();
        self.txn(move |txn| {
            Box::pin(async move {
                let updated = users::Entity::update_many()
                    .col_expr(
                        users::Column::TotpSecretEncrypted,
                        Expr::value(Option::<String>::None),
                    )
                    .col_expr(
                        users::Column::TotpEnabledAt,
                        Expr::value(Option::<UtcSeconds>::None),
                    )
                    .col_expr(
                        users::Column::TotpLastUsedAt,
                        Expr::value(Option::<UtcSeconds>::None),
                    )
                    .col_expr(users::Column::UpdatedAt, Expr::value(now))
                    .filter(users::Column::Id.eq(DbUuid(user_id)))
                    .exec(txn)
                    .await?;
                if updated.rows_affected == 0 {
                    return Ok(Err(AccountsError::NotFound));
                }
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

    /// `Accounts.verify_second_factor/2` over a TOTP or recovery code. Both
    /// branches consume what they accept with a conditional update.
    async fn verify_second_factor(
        &self,
        user: &users::Model,
        code: &str,
        secret_key_base: &str,
    ) -> Result<bool, AccountsError> {
        match totp::normalize(code) {
            totp::Code::Totp(code) => {
                let Some(encrypted) = user.totp_secret_encrypted.as_deref() else {
                    return Ok(false);
                };
                let Some(secret) = totp::decrypt_secret(encrypted, secret_key_base) else {
                    tracing::warn!(
                        user_id = %user.id.0,
                        "TOTP secret could not be decrypted; SECRET_KEY_BASE may have changed"
                    );
                    return Ok(false);
                };
                let last_used = user.totp_last_used_at.map(UtcSeconds::get);
                match totp::check(&secret, &code, last_used, self.clock.now()) {
                    Some(step) => self.advance_totp(user.id.0, step).await,
                    None => Ok(false),
                }
            }
            totp::Code::Recovery(code) => self.redeem_recovery_code(user.id.0, code).await,
            totp::Code::Invalid => Ok(false),
        }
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

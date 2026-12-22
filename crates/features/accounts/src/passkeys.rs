//! Persistence and ceremonies for `WebAuthn` passkeys. Ports
//! `Mydia.Accounts.{Passkey,Passkeys}` and the passkey parts of
//! `Mydia.Accounts`.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ActiveValue::Set, ColumnTrait as _, EntityTrait as _,
    IntoActiveModel as _, QueryFilter as _, QueryOrder as _,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::entities::user_passkeys;
use crate::users::verify_password;
use crate::webauthn::{
    Challenge, VerifiedAssertion, authentication_options, credential_id, registration_options,
    verify_authentication, verify_registration,
};
use crate::{Accounts, AccountsError};

/// A passkey as the service exposes it. The public key is never returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passkey {
    pub id: Uuid,
    pub name: String,
    pub credential_id: String,
    pub rp_id: String,
    pub sign_count: i32,
    pub aaguid: Option<String>,
    pub transports: Vec<String>,
    pub last_used_at: Option<DateTime<Utc>>,
    pub inserted_at: DateTime<Utc>,
}

impl Passkey {
    fn from_model(model: user_passkeys::Model) -> Self {
        Self {
            id: model.id.0,
            name: model.name,
            credential_id: model.credential_id,
            rp_id: model.rp_id,
            sign_count: model.sign_count,
            aaguid: model.aaguid,
            transports: parse_transports(&model.transports),
            last_used_at: model.last_used_at.map(UtcSeconds::get),
            inserted_at: model.inserted_at.get(),
        }
    }
}

/// `Passkey.transports/1`: parse the stored JSON array, keeping strings.
pub fn parse_transports(json: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(json).unwrap_or_default()
}

fn encode_transports(transports: &[String]) -> String {
    serde_json::to_string(transports).unwrap_or_else(|_| "[]".to_owned())
}

fn normalize_new_name(name: Option<&str>) -> String {
    match name.map(str::trim) {
        Some(trimmed) if !trimmed.is_empty() => trimmed.to_owned(),
        _ => "Passkey".to_owned(),
    }
}

fn validate_name(name: &str) -> Result<(), AccountsError> {
    if name.is_empty() {
        return Err(AccountsError::invalid("name", "can't be blank"));
    }
    if name.chars().count() > 100 {
        return Err(AccountsError::invalid(
            "name",
            "should be at most 100 character(s)",
        ));
    }
    Ok(())
}

fn is_unique_credential_violation(err: &AccountsError) -> bool {
    match err {
        AccountsError::Db(mydia_db::DbError::Query(db_err)) => matches!(
            db_err.sql_err(),
            Some(sea_orm::SqlErr::UniqueConstraintViolation(message))
                if message.contains("credential_id")
        ),
        AccountsError::Invalid { field, .. } => field == "credential_id",
        _ => false,
    }
}

pub(crate) fn invalid_passkey() -> AccountsError {
    AccountsError::invalid("", "Passkey not recognised")
}

impl Accounts {
    /// The user's passkeys, oldest first (`Passkeys.list/1`).
    pub async fn list_passkeys(&self, user_id: Uuid) -> Result<Vec<Passkey>, AccountsError> {
        let rows = user_passkeys::Entity::find()
            .filter(user_passkeys::Column::UserId.eq(DbUuid(user_id)))
            .order_by_asc(user_passkeys::Column::InsertedAt)
            .order_by_asc(user_passkeys::Column::Id)
            .all(self.db.conn())
            .await?;
        Ok(rows.into_iter().map(Passkey::from_model).collect())
    }

    /// Whether the user has a passkey for `rp_id`.
    pub async fn has_passkeys_for_rp(
        &self,
        user_id: Uuid,
        rp_id: &str,
    ) -> Result<bool, AccountsError> {
        Ok(user_passkeys::Entity::find()
            .filter(user_passkeys::Column::UserId.eq(DbUuid(user_id)))
            .filter(user_passkeys::Column::RpId.eq(rp_id))
            .one(self.db.conn())
            .await?
            .is_some())
    }

    async fn passkeys_for_rp(
        &self,
        user_id: Uuid,
        rp_id: &str,
    ) -> Result<Vec<user_passkeys::Model>, AccountsError> {
        Ok(user_passkeys::Entity::find()
            .filter(user_passkeys::Column::UserId.eq(DbUuid(user_id)))
            .filter(user_passkeys::Column::RpId.eq(rp_id))
            .order_by_asc(user_passkeys::Column::InsertedAt)
            .all(self.db.conn())
            .await?)
    }

    /// Starts adding a passkey (`Passkeys.registration_challenge/3`): the
    /// challenge plus options excluding the user's existing passkeys on this
    /// relying party.
    pub async fn passkey_registration_challenge(
        &self,
        user_id: Uuid,
        rp_id: &str,
        origin: &str,
    ) -> Result<(Challenge, Value), AccountsError> {
        let user = self
            .user_row(user_id)
            .await?
            .ok_or(AccountsError::NotFound)?;
        let challenge = Challenge::new(rp_id, origin, "preferred");
        let existing = self.passkeys_for_rp(user_id, rp_id).await?;
        let exclude: Vec<(String, Vec<String>)> = existing
            .into_iter()
            .map(|p| (p.credential_id, parse_transports(&p.transports)))
            .collect();
        let options = registration_options(
            &challenge,
            user_id,
            user.username.as_deref(),
            user.display_name.as_deref(),
            &exclude,
        );
        Ok((challenge, options))
    }

    /// `Accounts.begin_passkey_registration/4`: the current password is
    /// required so a hijacked session cannot plant a permanent credential.
    pub async fn begin_passkey_registration(
        &self,
        user_id: Uuid,
        current_password: &str,
        rp_id: &str,
        origin: &str,
    ) -> Result<(Challenge, Value), AccountsError> {
        let user = self
            .user_row(user_id)
            .await?
            .ok_or(AccountsError::NotFound)?;
        if !verify_password(current_password.to_owned(), user.password_hash.clone()).await {
            return Err(AccountsError::invalid("", "Current password is incorrect"));
        }
        self.passkey_registration_challenge(user_id, rp_id, origin)
            .await
    }

    /// `Accounts.register_passkey/4`: verifies the attestation and stores the
    /// credential.
    pub async fn register_passkey(
        &self,
        user_id: Uuid,
        challenge: &Challenge,
        payload: &Value,
        name: Option<&str>,
    ) -> Result<Passkey, AccountsError> {
        if self.user_row(user_id).await?.is_none() {
            return Err(AccountsError::NotFound);
        }
        let name = normalize_new_name(name);
        validate_name(&name)?;
        let verified = verify_registration(challenge, payload).map_err(|reason| {
            tracing::info!(?reason, "Passkey registration rejected");
            invalid_passkey()
        })?;
        let now = self.now();
        let sign_count = i32::try_from(verified.sign_count).unwrap_or(i32::MAX);
        let model = user_passkeys::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            user_id: Set(DbUuid(user_id)),
            credential_id: Set(verified.credential_id),
            public_key: Set(verified.public_key),
            rp_id: Set(challenge.rp_id.clone()),
            sign_count: Set(sign_count),
            aaguid: Set(verified.aaguid),
            transports: Set(encode_transports(&verified.transports)),
            name: Set(name),
            last_used_at: Set(None),
            inserted_at: Set(now),
            updated_at: Set(now),
        };
        model
            .insert(self.db.conn())
            .await
            .map(Passkey::from_model)
            .map_err(|err| {
                let err = AccountsError::from(err);
                if is_unique_credential_violation(&err) {
                    AccountsError::Conflict(
                        "This device already has a passkey for this account".to_owned(),
                    )
                } else {
                    err
                }
            })
    }

    /// Renames one of the user's passkeys.
    pub async fn rename_passkey(
        &self,
        user_id: Uuid,
        passkey_id: &str,
        name: &str,
    ) -> Result<Passkey, AccountsError> {
        let model = self
            .owned_passkey(user_id, passkey_id)
            .await?
            .ok_or(AccountsError::NotFound)?;
        let name = name.trim();
        validate_name(name)?;
        let mut active = model.into_active_model();
        active.name = Set(name.to_owned());
        active.updated_at = Set(self.now());
        active
            .update(self.db.conn())
            .await
            .map(Passkey::from_model)
            .map_err(AccountsError::from)
    }

    /// Removes one of the user's passkeys after checking their current
    /// password (`Accounts.delete_passkey/3`).
    pub async fn delete_passkey(
        &self,
        user_id: Uuid,
        passkey_id: &str,
        current_password: &str,
    ) -> Result<(), AccountsError> {
        let user = self
            .user_row(user_id)
            .await?
            .ok_or(AccountsError::NotFound)?;
        if !verify_password(current_password.to_owned(), user.password_hash).await {
            return Err(AccountsError::invalid("", "Current password is incorrect"));
        }
        let Some(model) = self.owned_passkey(user_id, passkey_id).await? else {
            return Err(AccountsError::NotFound);
        };
        user_passkeys::Entity::delete_by_id(model.id)
            .exec(self.db.conn())
            .await?;
        Ok(())
    }

    async fn owned_passkey(
        &self,
        user_id: Uuid,
        passkey_id: &str,
    ) -> Result<Option<user_passkeys::Model>, AccountsError> {
        let Ok(id) = Uuid::parse_str(passkey_id) else {
            return Ok(None);
        };
        Ok(user_passkeys::Entity::find()
            .filter(user_passkeys::Column::Id.eq(DbUuid(id)))
            .filter(user_passkeys::Column::UserId.eq(DbUuid(user_id)))
            .one(self.db.conn())
            .await?)
    }

    /// `Accounts.passkey_authentication_challenge/3`: a challenge and the
    /// JSON request options. `None` is passwordless sign-in (user
    /// verification required, any discoverable passkey); a user is a second
    /// factor (that user's passkeys on `rp_id`).
    pub async fn passkey_authentication_challenge(
        &self,
        rp_id: &str,
        origin: &str,
        user_id: Option<Uuid>,
    ) -> Result<(Challenge, Value), AccountsError> {
        match user_id {
            None => {
                let challenge = Challenge::new(rp_id, origin, "required");
                let options = authentication_options(&challenge, &[]);
                Ok((challenge, options))
            }
            Some(user_id) => {
                let challenge = Challenge::new(rp_id, origin, "preferred");
                let passkeys = self.passkeys_for_rp(user_id, rp_id).await?;
                let allow: Vec<(String, Vec<String>)> = passkeys
                    .into_iter()
                    .map(|p| (p.credential_id, parse_transports(&p.transports)))
                    .collect();
                let options = authentication_options(&challenge, &allow);
                Ok((challenge, options))
            }
        }
    }

    /// `Accounts.authenticate_passkey/2`: verifies a passwordless assertion
    /// and returns the passkey's owner.
    pub async fn authenticate_passkey(
        &self,
        challenge: &Challenge,
        payload: &Value,
    ) -> Result<Uuid, AccountsError> {
        self.authenticate_passkey_for(challenge, payload, None)
            .await
    }

    /// Verifies an assertion. With `user_id`, only that user's passkeys are
    /// considered, so a second-factor check never touches another account's
    /// counter.
    pub async fn authenticate_passkey_for(
        &self,
        challenge: &Challenge,
        payload: &Value,
        user_id: Option<Uuid>,
    ) -> Result<Uuid, AccountsError> {
        let cred_id = credential_id(payload).map_err(|_| invalid_passkey())?;
        let mut query = user_passkeys::Entity::find()
            .filter(user_passkeys::Column::CredentialId.eq(cred_id.as_str()));
        if let Some(user_id) = user_id {
            query = query.filter(user_passkeys::Column::UserId.eq(DbUuid(user_id)));
        }
        let passkey = query.one(self.db.conn()).await?;
        let Some(passkey) = passkey else {
            return Err(invalid_passkey());
        };
        if passkey.rp_id != challenge.rp_id {
            return Err(invalid_passkey());
        }
        let verified: VerifiedAssertion = verify_authentication(
            challenge,
            payload,
            &passkey.credential_id,
            &passkey.public_key,
        )
        .map_err(|reason| {
            tracing::info!(?reason, "Passkey assertion rejected");
            invalid_passkey()
        })?;
        if let Some(handle) = &verified.user_handle
            && Uuid::from_slice(handle).ok() != Some(passkey.user_id.0)
        {
            return Err(invalid_passkey());
        }
        self.record_passkey_use(&passkey, verified.sign_count)
            .await?;
        Ok(passkey.user_id.0)
    }

    /// `Passkeys.record_use/2`: a conditional UPDATE, so two concurrent
    /// assertions cannot both move the counter and a counter that did not
    /// advance matches no row. A zero counter (synced passkeys) requires the
    /// stored counter to still be zero.
    async fn record_passkey_use(
        &self,
        passkey: &user_passkeys::Model,
        count: u32,
    ) -> Result<(), AccountsError> {
        let Ok(count_i32) = i32::try_from(count) else {
            return Err(invalid_passkey());
        };
        let now = self.now();
        let mut query = user_passkeys::Entity::update_many()
            .col_expr(user_passkeys::Column::SignCount, Expr::value(count_i32))
            .col_expr(user_passkeys::Column::LastUsedAt, Expr::value(now))
            .col_expr(user_passkeys::Column::UpdatedAt, Expr::value(now))
            .filter(user_passkeys::Column::Id.eq(passkey.id));
        query = if count == 0 {
            query.filter(user_passkeys::Column::SignCount.eq(0))
        } else {
            query.filter(user_passkeys::Column::SignCount.lt(count_i32))
        };
        let result = query.exec(self.db.conn()).await?;
        if result.rows_affected != 1 {
            tracing::warn!(
                credential_id = %passkey.credential_id,
                "Passkey rejected: sign count went backwards, possible cloned authenticator"
            );
            return Err(invalid_passkey());
        }
        Ok(())
    }

    /// `Accounts.verify_second_factor/2` with a passkey assertion.
    pub async fn verify_passkey_second_factor(
        &self,
        user_id: Uuid,
        challenge: &Challenge,
        payload: &Value,
    ) -> Result<(), AccountsError> {
        match self
            .authenticate_passkey_for(challenge, payload, Some(user_id))
            .await
        {
            Ok(owner) if owner == user_id => Ok(()),
            Ok(_) | Err(AccountsError::Invalid { .. }) => {
                Err(AccountsError::invalid("", "Invalid code"))
            }
            Err(other) => Err(other),
        }
    }
}

/// Encode a challenge into a signed token claim map.
pub(crate) fn challenge_claims(
    challenge: &Challenge,
    purpose: &str,
    user_id: Option<Uuid>,
) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("purpose".into(), Value::from(purpose));
    map.insert("challenge".into(), Value::from(challenge.encoded()));
    map.insert("rp_id".into(), Value::from(challenge.rp_id.clone()));
    map.insert("origin".into(), Value::from(challenge.origin.clone()));
    map.insert(
        "user_verification".into(),
        Value::from(challenge.user_verification.clone()),
    );
    if let Some(id) = user_id {
        map.insert("user_id".into(), Value::from(id.to_string()));
    }
    map
}

/// Reconstruct a challenge from verified token claims. `purpose` must match.
pub(crate) fn challenge_from_claims(
    claims: &crate::crypto::jwt::Claims,
    purpose: &str,
) -> Option<(Challenge, Option<Uuid>)> {
    let text = |key: &str| claims.extra.get(key).and_then(Value::as_str);
    if text("purpose") != Some(purpose) {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(text("challenge")?).ok()?;
    let challenge = Challenge {
        bytes,
        rp_id: text("rp_id")?.to_owned(),
        origin: text("origin")?.to_owned(),
        user_verification: text("user_verification")?.to_owned(),
    };
    let user_id = text("user_id")
        .or(claims.user_id.as_deref())
        .and_then(|id| Uuid::parse_str(id).ok());
    Some((challenge, user_id))
}

/// The relying party for a request (`PasskeySession.relying_party/1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelyingParty {
    pub rp_id: String,
    pub origin: String,
}

impl RelyingParty {
    /// From an origin URL (`https://host[:port]` or `http://localhost[:port]`).
    pub fn from_url(url: &str) -> Option<Self> {
        let parsed = url::Url::parse(url).ok()?;
        let scheme = parsed.scheme();
        let host = parsed.host_str()?.to_owned();
        let host = host.to_lowercase();
        build(scheme, &host, parsed.port_or_known_default())
    }
}

fn build(scheme: &str, host: &str, port: Option<u16>) -> Option<RelyingParty> {
    if host.is_empty() || is_ip_address(host) {
        return None;
    }
    let allowed = scheme == "https" || (scheme == "http" && is_localhost(host));
    if !allowed {
        return None;
    }
    let origin = match (scheme, port) {
        ("https", Some(443) | None) => format!("https://{host}"),
        ("http", Some(80) | None) => format!("http://{host}"),
        (scheme, Some(port)) => format!("{scheme}://{host}:{port}"),
        (scheme, None) => format!("{scheme}://{host}"),
    };
    Some(RelyingParty {
        rp_id: host.to_owned(),
        origin,
    })
}

fn is_localhost(host: &str) -> bool {
    host == "localhost" || host.ends_with(".localhost")
}

fn is_ip_address(host: &str) -> bool {
    let trimmed = host.trim_start_matches('[').trim_end_matches(']');
    trimmed.parse::<std::net::IpAddr>().is_ok()
}

/// `PasskeySession.credential_param/1`: only accepts an object.
pub(crate) fn credential_param(params: &Value) -> Value {
    params
        .get("credential")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relying_party_rules_match_elixir() {
        let secure = RelyingParty::from_url("https://Mydia.Example.com/profile");
        assert_eq!(
            secure,
            Some(RelyingParty {
                rp_id: "mydia.example.com".to_owned(),
                origin: "https://mydia.example.com".to_owned(),
            })
        );
        assert_eq!(
            RelyingParty::from_url("https://mydia.example.com:8443/profile").map(|rp| rp.origin),
            Some("https://mydia.example.com:8443".to_owned())
        );
        assert_eq!(
            RelyingParty::from_url("http://localhost:4000/auth/login"),
            Some(RelyingParty {
                rp_id: "localhost".to_owned(),
                origin: "http://localhost:4000".to_owned(),
            })
        );
        assert!(RelyingParty::from_url("http://mydia.lan/").is_none());
        assert!(RelyingParty::from_url("https://192.168.1.10:4443/").is_none());
        assert!(RelyingParty::from_url("https://[::1]/").is_none());
        assert!(RelyingParty::from_url("http://127.0.0.1:4000/").is_none());
        assert!(RelyingParty::from_url("not a url").is_none());
    }

    #[test]
    fn names_are_normalized_and_validated() {
        assert_eq!(normalize_new_name(Some("  ")), "Passkey");
        assert_eq!(normalize_new_name(None), "Passkey");
        assert_eq!(normalize_new_name(Some(" Laptop ")), "Laptop");
        assert!(validate_name("").is_err());
        assert!(validate_name(&"a".repeat(101)).is_err());
        assert!(validate_name("Laptop").is_ok());
    }
}

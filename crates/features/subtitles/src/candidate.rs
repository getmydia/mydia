//! `Mydia.Subtitles.Candidate`: signed search candidates. The download
//! mutation takes a token the server issued, never a raw provider file id.
//! Tokens are `Phoenix.Token`s (salt `subtitle candidate`, 15 minutes) over
//! the candidate as JSON; only this server reads them.

use chrono::{DateTime, Utc};
use mydia_core::plug_crypto::{self, Etf};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::providers::{FileId, ProviderType};

const SALT: &str = "subtitle candidate";
/// Fifteen minutes (`@max_age`).
pub const MAX_AGE_S: i64 = 900;

/// The candidate fields a token carries (`@fields` plus the file).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Payload {
    pub provider_id: Option<String>,
    pub provider_type: ProviderType,
    pub provider_name: Option<String>,
    pub file_id: FileId,
    pub language: String,
    pub format: String,
    pub subtitle_hash: String,
    pub rating: Option<f64>,
    pub download_count: Option<i64>,
    pub hearing_impaired: bool,
    pub media_file_id: Uuid,
}

/// Why a token was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    Expired,
    Invalid,
    MediaFileMismatch,
}

/// Signs a candidate.
pub fn sign(secret_key_base: &str, payload: &Payload, now: DateTime<Utc>) -> String {
    let json = serde_json::to_vec(payload).unwrap_or_default();
    plug_crypto::sign(
        secret_key_base,
        SALT,
        &Etf::Binary(json),
        now.timestamp_millis(),
        MAX_AGE_S,
    )
}

/// Verifies a token and that it was issued for `media_file_id`.
pub fn verify(
    secret_key_base: &str,
    token: &str,
    media_file_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Payload, VerifyError> {
    // Without the age limit first, to tell an expired token from a forged one.
    let Some(data) = plug_crypto::verify(secret_key_base, SALT, token, None, now) else {
        return Err(VerifyError::Invalid);
    };
    let max_age = std::time::Duration::from_secs(MAX_AGE_S.unsigned_abs());
    if plug_crypto::verify(secret_key_base, SALT, token, Some(max_age), now).is_none() {
        return Err(VerifyError::Expired);
    }
    let Etf::Binary(json) = data else {
        return Err(VerifyError::Invalid);
    };
    let payload: Payload = serde_json::from_slice(&json).map_err(|_| VerifyError::Invalid)?;
    if payload.media_file_id != media_file_id {
        return Err(VerifyError::MediaFileMismatch);
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test")]
    use super::*;

    #[test]
    fn round_trip_expiry_and_mismatch() {
        let key = "k".repeat(64);
        let file = Uuid::new_v4();
        let payload = Payload {
            provider_id: Some("registry::gestdown".into()),
            provider_type: ProviderType::Gestdown,
            provider_name: Some("Gestdown".into()),
            file_id: FileId::Text("abc".into()),
            language: "en".into(),
            format: "srt".into(),
            subtitle_hash: "abc".into(),
            rating: None,
            download_count: Some(3),
            hearing_impaired: false,
            media_file_id: file,
        };
        let now = Utc::now();
        let token = sign(&key, &payload, now);
        assert_eq!(verify(&key, &token, file, now).unwrap(), payload);
        assert_eq!(
            verify(&key, &token, Uuid::new_v4(), now),
            Err(VerifyError::MediaFileMismatch)
        );
        let later = now + chrono::Duration::seconds(901);
        assert_eq!(verify(&key, &token, file, later), Err(VerifyError::Expired));
        assert_eq!(
            verify("other", &token, file, now),
            Err(VerifyError::Invalid)
        );
        assert_eq!(
            verify(&key, "garbage", file, now),
            Err(VerifyError::Invalid)
        );
    }
}

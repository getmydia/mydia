//! `MetadataRelay.Pairing.Handler`: validation around [`Pairing`].

use std::sync::LazyLock;

use mydia_core::error::{Classify, ErrorKind};
use regex::Regex;
use serde_json::Value;

use super::{ClaimOpts, Pairing};

/// A sealed blob larger than this is refused (`@max_sealed_bytes`).
pub const MAX_SEALED_BYTES: usize = 8192;

/// So is a larger `node_addr`, which Elixir takes at any size: claims are held
/// in the memory every other pairing shares.
pub const MAX_NODE_ADDR_BYTES: usize = 8192;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClaimError {
    #[error("Claim code not found or expired")]
    NotFound,
    #[error("{0}")]
    Validation(String),
}

impl Classify for ClaimError {
    fn kind(&self) -> ErrorKind {
        match self {
            ClaimError::NotFound => ErrorKind::NotFound,
            ClaimError::Validation(_) => ErrorKind::Invalid,
        }
    }
}

fn invalid(message: &str) -> ClaimError {
    ClaimError::Validation(message.to_owned())
}

/// `create_claim/1`: the new claim code.
pub async fn create_claim(pairing: &Pairing, params: &Value) -> Result<String, ClaimError> {
    let node_addr = validate_node_addr(params.get("node_addr"))?;
    Ok(pairing
        .create_claim(node_addr, ClaimOpts::default())
        .await
        .code)
}

/// `get_claim/1`: the stored node address.
pub async fn get_claim(pairing: &Pairing, code: &str) -> Result<Vec<u8>, ClaimError> {
    pairing.get_claim(code).await.ok_or(ClaimError::NotFound)
}

/// `delete_claim/1`.
pub async fn delete_claim(pairing: &Pairing, code: &str) {
    pairing.delete_claim(code).await;
}

/// `store_sealed_claim/1`.
pub async fn store_sealed_claim(pairing: &Pairing, params: &Value) -> Result<(), ClaimError> {
    let lookup_key = validate_lookup_key(params.get("lookup_key"))?;
    let sealed = validate_sealed(params.get("sealed"))?;
    pairing.store_sealed(lookup_key, sealed).await;
    Ok(())
}

/// `get_sealed_claim/1`.
pub async fn get_sealed_claim(pairing: &Pairing, lookup_key: &str) -> Result<Vec<u8>, ClaimError> {
    validate_lookup_key(Some(&Value::String(lookup_key.to_owned())))?;
    pairing
        .fetch_sealed(lookup_key)
        .await
        .ok_or(ClaimError::NotFound)
}

/// `delete_sealed_claim/1`.
pub async fn delete_sealed_claim(pairing: &Pairing, lookup_key: &str) -> Result<(), ClaimError> {
    validate_lookup_key(Some(&Value::String(lookup_key.to_owned())))?;
    pairing.delete_sealed(lookup_key).await;
    Ok(())
}

static LOOKUP_KEY: LazyLock<Regex> = LazyLock::new(|| {
    // `\A[0-9a-f]{64}\z`: the pattern is a literal, so it always compiles.
    Regex::new(r"\A[0-9a-f]{64}\z").unwrap_or_else(|_| unreachable!())
});

fn validate_lookup_key(key: Option<&Value>) -> Result<&str, ClaimError> {
    match key {
        Some(Value::String(key)) if LOOKUP_KEY.is_match(key) => Ok(key),
        Some(Value::String(_)) => Err(invalid("lookup_key must be 64 lowercase hex characters")),
        _ => Err(invalid("lookup_key is required")),
    }
}

fn validate_sealed(sealed: Option<&Value>) -> Result<&str, ClaimError> {
    match sealed {
        Some(Value::String(sealed)) if !sealed.is_empty() => {
            if sealed.len() <= MAX_SEALED_BYTES {
                Ok(sealed)
            } else {
                Err(ClaimError::Validation(format!(
                    "sealed exceeds {MAX_SEALED_BYTES} bytes"
                )))
            }
        }
        _ => Err(invalid("sealed is required")),
    }
}

fn validate_node_addr(node_addr: Option<&Value>) -> Result<&str, ClaimError> {
    match node_addr {
        None | Some(Value::Null) => Err(invalid("node_addr is required")),
        Some(Value::String(s)) if s.is_empty() => Err(invalid("node_addr is required")),
        Some(Value::String(s)) if s.len() > MAX_NODE_ADDR_BYTES => Err(ClaimError::Validation(
            format!("node_addr exceeds {MAX_NODE_ADDR_BYTES} bytes"),
        )),
        Some(Value::String(s)) => {
            // `Jason.decode/1`: any JSON text; numbers are not range-checked.
            match serde_json::from_str::<serde::de::IgnoredAny>(s) {
                Ok(_) => Ok(s),
                Err(_) => Err(invalid("node_addr must be valid JSON")),
            }
        }
        Some(_) => Err(invalid("node_addr must be a string")),
    }
}

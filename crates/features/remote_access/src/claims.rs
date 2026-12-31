//! Pairing claim codes (`RemoteAccess.generate_claim_code/2`,
//! `PairingClaim`): a short code a signed-in user shows a new player, published
//! so that typing it finds this node, and swept once expired.
//!
//! The code is made here and never sent anywhere. What it leads to is
//! published in two ways, both readable only with the code:
//!
//! - as a public record that needs no Mydia service
//!   (`mydia_p2p_core::pairing_lookup`, unlike Elixir), which players look for
//!   first;
//! - to the metadata relay, as Elixir does (`mydia_p2p_core::pairing_seal`),
//!   for players released before the public record. Those on a TV have room
//!   for six characters only and submit at the sixth, so the first
//!   [`SHORT_CODE_LENGTH`] are registered as a code of their own, and
//!   [`crate::pairing`] accepts them. The relay limits guesses; the public
//!   record does not, so the short form is never published there.
//!
//! Both are best effort: QR pairing dials the node address directly, so with
//! neither the claim has `typed_code: false`.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_http::AppState;
use mydia_net::Client;
use mydia_p2p_core::pairing_lookup;
use mydia_p2p_core::pairing_seal::{self, ClaimPayload, SealedClaim};
use rand::RngCore as _;
use sea_orm::{ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set};
use serde_json::json;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::config::{RemoteAccess, RemoteAccessError};
use crate::entities::pairing_claims;
use crate::relays;

/// The code alphabet: no 0/O or 1/I/L, which are easy to misread
/// (`@code_chars`).
pub const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";

/// Characters in a code: about 40 bits, the whole security bound of the
/// published entries. Elixir's codes have 6, which is too few for a record
/// anybody may guess at (`mydia_p2p_core::pairing_lookup`).
pub const CODE_LENGTH: usize = 8;
const _: () = assert!(CODE_LENGTH >= pairing_lookup::MIN_CODE_LEN);

/// How much of a code a TV player released before 8-character codes can
/// enter: the length of Elixir's codes.
pub const SHORT_CODE_LENGTH: usize = 6;

/// The part of `code` such a player sends; `None` when that is all of it.
pub fn short_code(code: &str) -> Option<&str> {
    code.get(..SHORT_CODE_LENGTH)
        .filter(|s| s.len() < code.len())
}

/// How long a claim lives (`@claim_ttl_seconds`).
pub const CLAIM_TTL: TimeDelta = TimeDelta::seconds(300);

/// How long the relay registration may take. Elixir's `Req` default
/// receive timeout; it does not retry.
const RELAY_TIMEOUT: Duration = Duration::from_secs(15);

/// How long after start the expired-claim sweep runs (`ResumeClaims`).
pub const SWEEP_DELAY: Duration = Duration::from_secs(5);

/// A new claim (`generateClaimCode`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimCode {
    pub code: String,
    /// Whole seconds, as stored.
    pub expires_at: DateTime<Utc>,
    /// Whether typing the code works: the public record is out, or the relay
    /// accepted the sealed claim (answered 204). False leaves QR pairing.
    pub typed_code: bool,
    /// What the QR code carries besides the code.
    pub instance_id: String,
    pub node_addr: String,
}

/// Why no claim was made.
#[derive(Debug, thiserror::Error)]
pub enum ClaimError {
    /// Remote access is off (`:disabled`).
    #[error("remote access is disabled")]
    Disabled,
    /// The p2p node has no address yet (`:p2p_not_ready`).
    #[error("the p2p node is not ready")]
    P2pNotReady,
    /// No instance id to seal (`:not_configured`).
    #[error("remote access is not configured")]
    NotConfigured,
    /// Sealing failed.
    #[error("could not seal the claim: {0}")]
    Seal(String),
    #[error(transparent)]
    RemoteAccess(#[from] RemoteAccessError),
    #[error("database error: {0}")]
    Db(#[from] sea_orm::DbErr),
}

impl Classify for ClaimError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Disabled => ErrorKind::Forbidden,
            Self::P2pNotReady | Self::NotConfigured => ErrorKind::Unavailable,
            Self::Seal(_) | Self::Db(_) => ErrorKind::Internal,
            Self::RemoteAccess(e) => e.kind(),
        }
    }
}

/// A fresh code: [`CODE_LENGTH`] characters of [`CODE_ALPHABET`], each
/// drawn by rejection sampling over random bytes so every character is
/// equally likely (`generate_code_string/1`; `rem(byte, 31)` alone would
/// favour the first eight).
pub fn generate_code() -> String {
    let count = CODE_ALPHABET.len();
    // The largest multiple of `count` that fits in a byte.
    let limit = 256 / count * count;
    let mut rng = rand::rng();
    let mut code = String::with_capacity(CODE_LENGTH);
    while code.len() < CODE_LENGTH {
        let mut byte = [0u8; 1];
        rng.fill_bytes(&mut byte);
        let byte = usize::from(byte[0]);
        if byte < limit {
            code.push(char::from(CODE_ALPHABET[byte % count]));
        }
    }
    code
}

/// The guess-counter bucket for p2p pairing (`p2p_limiter_key/0`): global,
/// as iroh node ids are free to mint.
pub const GUESS_BUCKET: &str = "p2p:pairing";

/// The claim code service.
pub struct Claims {
    db: Db,
    config: ConfigHandle,
    clock: Arc<dyn Clock>,
    remote: Arc<RemoteAccess>,
    net: Client,
}

impl Claims {
    pub fn new(
        db: Db,
        config: ConfigHandle,
        clock: Arc<dyn Clock>,
        remote: Arc<RemoteAccess>,
    ) -> Self {
        Self {
            db,
            config,
            clock,
            remote,
            net: Client::direct(),
        }
    }

    /// The service over the server's state; `None` without the
    /// [`RemoteAccess`] service.
    pub fn from_state(state: &AppState) -> Option<Self> {
        let remote = state.services.get::<RemoteAccess>()?;
        Some(Self::new(
            state.db.clone(),
            state.config.clone(),
            state.clock.clone(),
            remote,
        ))
    }

    /// A new claim for `user_id` (`generate_claim_code/2`): refused while
    /// remote access is off; needs the node's address and the instance id;
    /// seals `(code, node_addr, instance_id)`, stores the claim for
    /// [`CLAIM_TTL`], clears the p2p guess counter (so whoever burned the
    /// last claim cannot keep the owner locked out), then publishes the public
    /// record and registers the sealed claim with the metadata relay
    /// (`POST <relay>/pairing/v2/claim`, direct, no retry). It returns once
    /// either has worked, so one that is down or slow costs nothing.
    pub async fn generate(&self, user_id: Uuid) -> Result<ClaimCode, ClaimError> {
        if !self.remote.enabled() {
            return Err(ClaimError::Disabled);
        }
        let node_addr = self
            .remote
            .host()
            .snapshot()
            .node_addr
            .filter(|a| !a.is_empty())
            .ok_or(ClaimError::P2pNotReady)?;
        let instance_id = self
            .remote
            .existing_config()
            .await?
            .map(|c| c.instance_id)
            .filter(|id| !id.is_empty())
            .ok_or(ClaimError::NotConfigured)?;
        let code = generate_code();

        // Argon2 at 64 MiB: off the async threads.
        let payload = ClaimPayload {
            node_addr: node_addr.clone(),
            instance_id: instance_id.clone(),
        };
        let (to_seal, sealing) = (code.clone(), payload.clone());
        let sealed =
            tokio::task::spawn_blocking(move || pairing_seal::seal_claim(&to_seal, &sealing))
                .await
                .map_err(|e| ClaimError::Seal(e.to_string()))?
                .map_err(|e| ClaimError::Seal(e.to_string()))?;

        let now = UtcSeconds::new(self.clock.now());
        let expires_at = UtcSeconds::new(now.get() + CLAIM_TTL);
        pairing_claims::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            code: Set(code.clone()),
            user_id: Set(DbUuid(user_id)),
            expires_at: Set(expires_at),
            used_at: Set(None),
            device_id: Set(None),
            inserted_at: Set(now),
            updated_at: Set(now),
            lookup_key: Set(Some(sealed.lookup_key.clone())),
        }
        .insert(self.db.conn())
        .await?;

        self.remote.guesses().reset(GUESS_BUCKET);

        let relay_url = relays::metadata_relay_url(&self.config.current());
        let registration = tokio::spawn(register(self.net.clone(), relay_url.clone(), sealed));
        if let Some(short) = short_code(&code) {
            let (net, short, payload) = (self.net.clone(), short.to_owned(), payload.clone());
            tokio::spawn(async move {
                let sealing =
                    tokio::task::spawn_blocking(move || pairing_seal::seal_claim(&short, &payload));
                match sealing.await {
                    Ok(Ok(sealed)) => {
                        register(net, relay_url, sealed).await;
                    }
                    failed => tracing::warn!("Could not seal the short pairing code: {failed:?}"),
                }
            });
        }
        // A task of its own: the record must go out even when the relay
        // answers first.
        let (remote, published_code) = (self.remote.clone(), code.clone());
        let publication =
            tokio::spawn(
                async move { remote.host().publish_code(&published_code, &payload).await },
            );
        let typed_code = either(publication, registration).await;
        tracing::debug!("Pairing claim created, typed_code={typed_code}");
        Ok(ClaimCode {
            code,
            expires_at: expires_at.get(),
            typed_code,
            instance_id,
            node_addr,
        })
    }
}

/// Whether one of the two answers true, without waiting for the other then.
async fn either(a: JoinHandle<bool>, b: JoinHandle<bool>) -> bool {
    tokio::select! {
        Ok(true) = a => true,
        Ok(true) = b => true,
        else => false,
    }
}

/// `register_sealed_claim/3`: true when the relay answers 204.
async fn register(net: Client, relay_url: String, claim: SealedClaim) -> bool {
    let url = format!("{relay_url}/pairing/v2/claim");
    let body = json!({ "lookup_key": claim.lookup_key, "sealed": claim.sealed });
    match net.post_json(&url, &body, RELAY_TIMEOUT).await {
        Ok(reply) if reply.status == 204 => true,
        Ok(reply) => {
            tracing::warn!(
                "Pairing claim registration failed with status {}",
                reply.status
            );
            false
        }
        Err(error) => {
            tracing::warn!("Pairing claim registration error: {error}");
            false
        }
    }
}

/// Deletes every claim that has expired, used or not
/// (`cleanup_expired_claims/0`). Returns how many.
pub async fn sweep_expired(db: &Db, now: DateTime<Utc>) -> Result<u64, sea_orm::DbErr> {
    let deleted = pairing_claims::Entity::delete_many()
        .filter(pairing_claims::Column::ExpiresAt.lt(UtcSeconds::new(now)))
        .exec(db.conn())
        .await?;
    Ok(deleted.rows_affected)
}

/// Runs [`sweep_expired`] once, [`SWEEP_DELAY`] after start
/// (`ResumeClaims`).
pub fn spawn_startup_sweep(db: Db, clock: Arc<dyn Clock>) {
    tokio::spawn(async move {
        tokio::time::sleep(SWEEP_DELAY).await;
        match sweep_expired(&db, clock.now()).await {
            Ok(0) => {}
            Ok(count) => tracing::info!("Cleaned up {count} expired pairing claims on startup"),
            Err(error) => tracing::warn!("Expired pairing claim cleanup failed: {error}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn one_success_does_not_wait_for_the_other() {
        let never = || tokio::spawn(std::future::pending::<bool>());
        let says = |answer| tokio::spawn(std::future::ready(answer));
        assert!(either(never(), says(true)).await);
        assert!(either(says(true), never()).await);
        assert!(either(says(false), says(true)).await);
        assert!(!either(says(false), says(false)).await);
    }
}

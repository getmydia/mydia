//! Pairing a player over p2p with a claim code (`Mydia.RemoteAccess.Pairing`,
//! `Mydia.P2p.Server.handle_pairing_request/1`): the claim is consumed once,
//! a device is created for the claim's user, and the player gets an access
//! token, a media token and a device token.
//!
//! Guesses are limited globally ([`MAX_GUESSES`] per [`GUESS_WINDOW`]), not
//! per peer: iroh node ids cost nothing to mint. A request made while no
//! claim is live is refused before it is counted, so background grinding
//! cannot drain the budget ahead of a real pairing.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use mydia_accounts::Accounts;
use mydia_accounts::crypto::api_key;
use mydia_accounts::media_token::ALL_PERMISSIONS;
use mydia_config::ConfigHandle;
use mydia_core::auth::Role;
use mydia_core::clock::Clock;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_db::{Db, DbError};
use mydia_events::{Audience, Event, EventBus};
use mydia_http::AppState;
use mydia_net::Client;
use mydia_p2p_core::PairingResponse;
use mydia_p2p_core::pairing_seal::{self, normalize_code};
use rand::RngCore as _;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, ConnectionTrait, EntityTrait as _,
    PaginatorTrait as _, QueryFilter as _, QueryOrder as _, Set,
};
use serde::Serialize;
use uuid::Uuid;

use crate::claims::{CODE_ALPHABET, GUESS_BUCKET, SHORT_CODE_LENGTH, short_code};
use crate::config::RemoteAccess;
use crate::entities::{pairing_claims, remote_devices};
use crate::relays;

/// Guesses allowed per window (`@p2p_max_guesses`).
pub const MAX_GUESSES: u32 = 10;

/// The guess window, equal to the claim lifetime, so tripping the limit
/// burns the live claim (`@p2p_guess_window_seconds`).
pub const GUESS_WINDOW: Duration = Duration::from_mins(5);

/// The answer to a pairing request while remote access is off.
pub const DISABLED: &str = "Remote access is disabled on this server";

/// How long the relay cleanup may take; its outcome is never waited for.
const RELAY_TIMEOUT: Duration = Duration::from_secs(15);

/// A claim was consumed: the owner's devices page closes its pairing
/// dialog and refreshes (`publish_claim_consumed/1`, without the code).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClaimConsumed {
    pub user_id: Uuid,
}

impl Event for ClaimConsumed {
    const TOPIC: &'static str = "remote_access.claim_consumed";
    fn audience(&self) -> Audience {
        Audience::UserOrMinRole(self.user_id, Role::Admin)
    }
}

/// Why a pairing failed. The text is what Elixir puts in the response's
/// `error` (`inspect(reason)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingError {
    NotFound,
    AlreadyUsed,
    Expired,
    TooManyAttempts,
    /// The device fields failed `RemoteDevice.changeset/2`: `field
    /// message`.
    InvalidDevice(String),
    /// A database or hashing failure.
    Internal(String),
}

impl std::fmt::Display for PairingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str(":not_found"),
            Self::AlreadyUsed => f.write_str(":already_used"),
            Self::Expired => f.write_str(":expired"),
            Self::TooManyAttempts => f.write_str(":too_many_attempts"),
            Self::InvalidDevice(message) => write!(f, "invalid device: {message}"),
            Self::Internal(message) => write!(f, "internal error: {message}"),
        }
    }
}

/// A completed pairing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paired {
    pub device_id: Uuid,
    pub user_id: Uuid,
    pub access_token: String,
    pub media_token: String,
    /// The plain device token; only its Argon2 hash is stored.
    pub device_token: String,
}

/// `RemoteDevice.changeset/2`'s length checks on one field.
fn check_length(field: &str, value: &str, max: usize) -> Result<(), PairingError> {
    if value.trim().is_empty() {
        return Err(PairingError::InvalidDevice(format!(
            "{field} can't be blank"
        )));
    }
    if value.chars().count() > max {
        return Err(PairingError::InvalidDevice(format!(
            "{field} should be at most {max} character(s)"
        )));
    }
    Ok(())
}

/// The device's platform: its type, else its OS, else `unknown` (an empty
/// value counts as absent).
pub fn platform(device_type: Option<&str>, device_os: Option<&str>) -> String {
    [device_type, device_os]
        .into_iter()
        .flatten()
        .find(|v| !v.is_empty())
        .unwrap_or("unknown")
        .to_owned()
}

/// A fresh device token: 32 random bytes, unpadded base64
/// (`generate_device_token/0`).
fn device_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    STANDARD_NO_PAD.encode(bytes)
}

/// The pairing service.
pub struct Pairing {
    db: Db,
    config: ConfigHandle,
    clock: Arc<dyn Clock>,
    events: EventBus,
    remote: Arc<RemoteAccess>,
    accounts: Arc<Accounts>,
    net: Client,
}

impl Pairing {
    /// `accounts` must be the one registered in `Services` (it signs the
    /// tokens).
    pub fn new(
        db: Db,
        config: ConfigHandle,
        clock: Arc<dyn Clock>,
        events: EventBus,
        remote: Arc<RemoteAccess>,
        accounts: Arc<Accounts>,
    ) -> Self {
        Self {
            db,
            config,
            clock,
            events,
            remote,
            accounts,
            net: Client::direct(),
        }
    }

    /// The service over the server's state; `None` without the
    /// [`RemoteAccess`] or `Accounts` service.
    pub fn from_state(state: &AppState) -> Option<Self> {
        Some(Self::new(
            state.db.clone(),
            state.config.clone(),
            state.clock.clone(),
            state.events.clone(),
            state.services.get::<RemoteAccess>()?,
            state.services.get::<Accounts>()?,
        ))
    }

    /// Answers a p2p pairing request: refused while remote access is off,
    /// otherwise [`complete`](Self::complete). `direct_urls` is always empty:
    /// players never used it, and it stays only for the wire format.
    pub async fn handle(
        &self,
        claim_code: &str,
        device_name: &str,
        device_type: Option<&str>,
        device_os: Option<&str>,
    ) -> PairingResponse {
        let failure = |error: String| PairingResponse {
            success: false,
            media_token: None,
            access_token: None,
            device_token: None,
            error: Some(error),
            direct_urls: Vec::new(),
        };
        if !self.remote.enabled() {
            tracing::info!("P2P Request: Pairing refused, remote access is disabled");
            return failure(DISABLED.to_owned());
        }
        let platform = platform(device_type, device_os);
        match self.complete(claim_code, device_name, &platform).await {
            Ok(paired) => PairingResponse {
                success: true,
                media_token: Some(paired.media_token),
                access_token: Some(paired.access_token),
                device_token: Some(paired.device_token),
                error: None,
                direct_urls: Vec::new(),
            },
            Err(error) => {
                tracing::warn!("Pairing failed: {error}");
                failure(error.to_string())
            }
        }
    }

    /// `Pairing.complete_pairing/2`: counts the guess, then in one write
    /// transaction checks the claim, creates the device (token hashed with
    /// Argon2), records it as seen, and consumes the claim with a
    /// conditional `UPDATE` that exactly one concurrent caller wins; the
    /// loser's device is rolled back. Once committed, the relay entry is
    /// deleted (fire and forget) and [`ClaimConsumed`] is published.
    pub async fn complete(
        &self,
        claim_code: &str,
        device_name: &str,
        platform: &str,
    ) -> Result<Paired, PairingError> {
        let code = normalize_code(claim_code);
        let now = UtcSeconds::new(self.clock.now());
        if !self.any_live_claim(now).await? {
            return Err(PairingError::NotFound);
        }
        let guesses = self.remote.guesses();
        if !guesses.reserve(GUESS_BUCKET, MAX_GUESSES, GUESS_WINDOW) {
            tracing::warn!("P2P pairing blocked: too many failed claim code attempts");
            return Err(PairingError::TooManyAttempts);
        }

        let token = device_token();
        let hashed = token.clone();
        let token_hash = tokio::task::spawn_blocking(move || api_key::hash(&hashed))
            .await
            .map_err(|e| PairingError::Internal(e.to_string()))?;

        let refusal: Arc<Mutex<Option<PairingError>>> = Arc::default();
        let refused = refusal.clone();
        let (device_name, platform) = (device_name.to_owned(), platform.to_owned());
        let committed = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    match consume(txn, &code, &device_name, &platform, token_hash, now).await? {
                        Ok(consumed) => Ok(consumed),
                        Err(error) => {
                            *refused.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
                            // Rolls the device back.
                            Err(DbError::Query(sea_orm::DbErr::Custom(
                                "pairing refused".into(),
                            )))
                        }
                    }
                })
            })
            .await;
        let refusal = refusal
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let consumed = match (committed, refusal) {
            (Ok(consumed), _) => consumed,
            (Err(_), Some(error)) => {
                if matches!(error, PairingError::InvalidDevice(_)) {
                    // The code itself was right (Elixir resets on a valid claim).
                    guesses.reset(GUESS_BUCKET);
                }
                return Err(error);
            }
            (Err(error), None) => return Err(PairingError::Internal(error.to_string())),
        };
        guesses.reset(GUESS_BUCKET);

        self.after_commit(&consumed);
        let (access_token, _) = self
            .accounts
            .issue_access_token(consumed.user_id, Some(consumed.device_id));
        let (media_token, _) =
            self.accounts
                .issue_media_token(consumed.device_id, consumed.user_id, &ALL_PERMISSIONS);
        Ok(Paired {
            device_id: consumed.device_id,
            user_id: consumed.user_id,
            access_token,
            media_token,
            device_token: token,
        })
    }

    /// Whether any claim is unused and unexpired (`any_active_claim?/0`).
    async fn any_live_claim(&self, now: UtcSeconds) -> Result<bool, PairingError> {
        pairing_claims::Entity::find()
            .filter(pairing_claims::Column::UsedAt.is_null())
            .filter(pairing_claims::Column::ExpiresAt.gt(now))
            .count(self.db.conn())
            .await
            .map(|n| n > 0)
            .map_err(|e| PairingError::Internal(e.to_string()))
    }

    /// `finish_claim_consumption/2`: deletes the sealed relay entry in the
    /// background (the relay expires it anyway) and tells the owner's pages.
    fn after_commit(&self, consumed: &Consumed) {
        if let Some(lookup_key) = consumed.lookup_key.clone() {
            let relay_url = relays::metadata_relay_url(&self.config.current());
            let net = self.net.clone();
            let short = short_code(&consumed.code).map(str::to_owned);
            tokio::spawn(async move {
                delete_sealed(&net, &relay_url, &lookup_key).await;
                let Some(short) = short else { return };
                let derived =
                    tokio::task::spawn_blocking(move || pairing_seal::lookup_key_for(&short));
                if let Ok(Ok(lookup_key)) = derived.await {
                    delete_sealed(&net, &relay_url, &lookup_key).await;
                }
            });
        }
        self.events.publish(ClaimConsumed {
            user_id: consumed.user_id,
        });
    }
}

async fn delete_sealed(net: &Client, relay_url: &str, lookup_key: &str) {
    let url = format!("{relay_url}/pairing/v2/claim/{lookup_key}");
    match net.delete(&url, RELAY_TIMEOUT).await {
        Ok(204 | 404) => {}
        other => tracing::debug!("Sealed claim cleanup did not complete: {other:?}"),
    }
}

/// A claim consumed by a new device.
#[derive(Debug, Clone)]
struct Consumed {
    device_id: Uuid,
    user_id: Uuid,
    code: String,
    lookup_key: Option<String>,
}

/// The claim `code` names: the whole code, or the short form an older TV
/// player sends ([`SHORT_CODE_LENGTH`]). Of two claims sharing a short form,
/// the newer: the relay holds that one's address.
async fn find_claim<C: ConnectionTrait>(
    txn: &C,
    code: &str,
) -> Result<Option<pairing_claims::Model>, sea_orm::DbErr> {
    let exact = pairing_claims::Entity::find()
        .filter(pairing_claims::Column::Code.eq(code))
        .one(txn)
        .await?;
    // Only code characters may reach the LIKE pattern.
    let short = code.len() == SHORT_CODE_LENGTH && code.bytes().all(|b| CODE_ALPHABET.contains(&b));
    if exact.is_some() || !short {
        return Ok(exact);
    }
    pairing_claims::Entity::find()
        .filter(pairing_claims::Column::Code.starts_with(code))
        .order_by_desc(pairing_claims::Column::ExpiresAt)
        .one(txn)
        .await
}

/// The transaction body: `Ok(Err(_))` is a refusal the caller rolls back.
async fn consume<C: ConnectionTrait>(
    txn: &C,
    code: &str,
    device_name: &str,
    platform: &str,
    token_hash: String,
    now: UtcSeconds,
) -> Result<Result<Consumed, PairingError>, DbError> {
    let Some(claim) = find_claim(txn, code).await? else {
        return Ok(Err(PairingError::NotFound));
    };
    if claim.used_at.is_some() {
        return Ok(Err(PairingError::AlreadyUsed));
    }
    if now >= claim.expires_at {
        return Ok(Err(PairingError::Expired));
    }
    if let Err(error) =
        check_length("device_name", device_name, 100).and(check_length("platform", platform, 50))
    {
        return Ok(Err(error));
    }

    let device_id = Uuid::new_v4();
    remote_devices::ActiveModel {
        id: Set(DbUuid(device_id)),
        device_name: Set(device_name.to_owned()),
        platform: Set(platform.to_owned()),
        token_hash: Set(token_hash),
        // `touch_device/1` right after the insert.
        last_seen_at: Set(Some(now)),
        revoked_at: Set(None),
        user_id: Set(claim.user_id),
        inserted_at: Set(now),
        updated_at: Set(now),
        node_id: Set(None),
        client_device_id: Set(None),
    }
    .insert(txn)
    .await?;

    // Single use is a property of this write, not of the read above: of two
    // concurrent pairings with one code, exactly one matches the row.
    let consumed = pairing_claims::Entity::update_many()
        .col_expr(pairing_claims::Column::UsedAt, Expr::value(now))
        .col_expr(
            pairing_claims::Column::DeviceId,
            Expr::value(DbUuid(device_id)),
        )
        .col_expr(pairing_claims::Column::UpdatedAt, Expr::value(now))
        .filter(pairing_claims::Column::Id.eq(claim.id))
        .filter(pairing_claims::Column::UsedAt.is_null())
        .filter(pairing_claims::Column::ExpiresAt.gt(now))
        .exec(txn)
        .await?;
    if consumed.rows_affected != 1 {
        // Say which guard refused it (`consume_failure_reason/1`).
        let reason = match pairing_claims::Entity::find_by_id(claim.id)
            .one(txn)
            .await?
        {
            None => PairingError::NotFound,
            Some(c) if c.used_at.is_some() => PairingError::AlreadyUsed,
            Some(_) => PairingError::Expired,
        };
        return Ok(Err(reason));
    }
    Ok(Ok(Consumed {
        device_id,
        user_id: claim.user_id.0,
        code: claim.code,
        lookup_key: claim.lookup_key,
    }))
}

//! `MetadataRelay.TVDB.Auth`: the `GenServer` that holds the TVDB JWT.
//!
//! [`TvdbAuth`] is that process. Before [`TvdbAuth::start`] succeeds (and
//! when the relay has no usable key, so it is never started) the process does
//! not exist, and a call to it is [`TvdbError::NotRunning`], the `:noproc`
//! exit Elixir raises in the request.
//!
//! Timings, all from the injected [`Clock`]: a token is refreshed one hour
//! before it expires, or in one minute when that moment has passed; a failed
//! scheduled refresh is retried in five minutes. A token without a readable
//! `exp` is taken to last thirty days.
//!
//! Elixir quirk kept on purpose: a failed refresh (a 401 retry or a scheduled
//! one) leaves the state without a token, and the next request then sends
//! `Bearer ` with nothing after it.
//!
//! Deviations (review R41), invisible to clients:
//! - Elixir's refresh does not cancel a refresh already scheduled, so each
//!   successful refresh adds another timer and another daily login for good.
//!   Here at most one refresh is waiting: scheduling keeps the earliest.
//! - A 401 retry ([`TvdbAuth::refresh_stale`]) logs in only when the token
//!   that got the 401 is still the current one. Requests that hit a 401
//!   together share one login instead of one each.
//!
//! The state lock is held across a login, as the `GenServer` is: a request
//! that asks for the token during a login waits for the new one rather than
//! getting the old token and a 401.
//!
//! Deviation: a JWT whose `exp` is not an integer in `DateTime.from_unix!/1`'s
//! range crashes the `GenServer` in Elixir (the supervisor restarts it and logs
//! in again); here the token is taken to last thirty days.

use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use axum::http::{HeaderMap, HeaderValue, header};
use base64::Engine;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use chrono::{DateTime, TimeDelta, Utc};
use mydia_core::clock::Clock;
use mydia_core::error::{Classify, ErrorKind};
use serde_json::{Value, json};
use tokio::sync::{Mutex, Notify};

use crate::inspect;
use crate::proxy::tmdb::{decoded_body, transport_reason};
use crate::upstream::Upstream;

/// `@refresh_before_expiry`.
const REFRESH_BEFORE_EXPIRY: TimeDelta = TimeDelta::hours(1);
/// The delay when the refresh moment has passed.
const SOON: TimeDelta = TimeDelta::minutes(1);
/// The delay after a failed scheduled refresh.
const RETRY: TimeDelta = TimeDelta::minutes(5);
/// A token whose expiry cannot be read.
const FALLBACK_LIFETIME: TimeDelta = TimeDelta::days(30);

#[derive(Debug, thiserror::Error)]
pub enum TvdbError {
    /// The Auth process does not exist: TVDB is disabled, or not started.
    #[error("TVDB auth is not running")]
    NotRunning,
    #[error("TVDB_API_KEY environment variable is not set.\nPlease set it to your TVDB API key.\n")]
    MissingKey,
    /// `{:http_error, status, body}` of a login: the answer was not a 200
    /// with a token.
    #[error("TVDB answered {status}")]
    Http { status: u16, body: Value },
    /// An error Elixir returns as `{:error, reason}`, as `inspect(reason)`.
    #[error("{0}")]
    Transport(String),
    /// Elixir raises (a body that is not text): the caller gets a 500 with
    /// no detail.
    #[error("TVDB reply could not be encoded")]
    Raised,
    /// `{:authentication_failed, reason}`.
    #[error("TVDB authentication failed")]
    AuthenticationFailed(Box<TvdbError>),
}

impl TvdbError {
    /// `inspect(reason)` as it goes into an error message.
    pub fn inspect(&self) -> String {
        self.inspect_with(inspect::LIMIT)
    }

    fn inspect_with(&self, limit: usize) -> String {
        match self {
            TvdbError::Http { status, body } => inspect::http_error(*status, body, limit),
            TvdbError::Transport(text) => text.clone(),
            TvdbError::AuthenticationFailed(inner) => format!(
                "{{:authentication_failed, {}}}",
                inner.inspect_with(limit.saturating_sub(2))
            ),
            TvdbError::NotRunning | TvdbError::MissingKey | TvdbError::Raised => String::new(),
        }
    }
}

impl Classify for TvdbError {
    fn kind(&self) -> ErrorKind {
        match self {
            TvdbError::NotRunning | TvdbError::Transport(_) => ErrorKind::Unavailable,
            TvdbError::Http { .. } | TvdbError::AuthenticationFailed(_) => ErrorKind::Unauthorized,
            TvdbError::MissingKey | TvdbError::Raised => ErrorKind::Internal,
        }
    }
}

/// The process state: `%{token:, expires_at:}`.
struct State {
    token: Option<String>,
}

pub struct TvdbAuth {
    api_key: Option<String>,
    upstream: Upstream,
    clock: Arc<dyn Clock>,
    /// `None` until the process has started.
    state: Mutex<Option<State>>,
    /// The `:refresh_token` message waiting for its time (only the
    /// earliest is kept).
    due: StdMutex<Option<DateTime<Utc>>>,
    changed: Notify,
}

impl std::fmt::Debug for TvdbAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TvdbAuth").finish_non_exhaustive()
    }
}

impl TvdbAuth {
    /// A process that has not started. `upstream` is the TVDB v4 base;
    /// the login is `POST <base>/login`.
    pub fn new(api_key: Option<String>, upstream: Upstream, clock: Arc<dyn Clock>) -> TvdbAuth {
        TvdbAuth {
            api_key,
            upstream,
            clock,
            state: Mutex::new(None),
            due: StdMutex::new(None),
            changed: Notify::new(),
        }
    }

    /// `init/1`: the first login. On failure the process stays absent
    /// (`{:stop, {:authentication_failed, reason}}`; a missing key raises).
    pub async fn start(&self) -> Result<(), TvdbError> {
        let mut state = self.state.lock().await;
        match self.authenticate().await {
            Ok((token, expires_at)) => {
                self.schedule_refresh(expires_at);
                *state = Some(State { token: Some(token) });
                Ok(())
            }
            Err(TvdbError::MissingKey) => Err(TvdbError::MissingKey),
            Err(reason) => {
                tracing::error!("Failed to authenticate with TVDB: {}", reason.inspect());
                Err(TvdbError::AuthenticationFailed(Box::new(reason)))
            }
        }
    }

    /// `get_token`: the cached token (empty after a failed refresh).
    pub async fn token(&self) -> Result<String, TvdbError> {
        match &*self.state.lock().await {
            Some(state) => Ok(state.token.clone().unwrap_or_default()),
            None => Err(TvdbError::NotRunning),
        }
    }

    /// `refresh_token`: a new login now.
    pub async fn refresh_token(&self) -> Result<String, TvdbError> {
        self.refresh_token_unless(None).await
    }

    /// A login, skipped when a fresh token already replaced `rejected`.
    async fn refresh_token_unless(&self, rejected: Option<&str>) -> Result<String, TvdbError> {
        let mut state = self.state.lock().await;
        let Some(state) = state.as_mut() else {
            return Err(TvdbError::NotRunning);
        };
        if let (Some(rejected), Some(current)) = (rejected, &state.token)
            && current != rejected
        {
            return Ok(current.clone());
        }
        match self.authenticate().await {
            Ok((token, expires_at)) => {
                self.schedule_refresh(expires_at);
                state.token = Some(token.clone());
                Ok(token)
            }
            Err(reason) => {
                tracing::error!("Failed to refresh TVDB token: {}", reason.inspect());
                state.token = None;
                Err(reason)
            }
        }
    }

    /// The 401 retry's refresh: a new login, unless another request already
    /// replaced `stale` with a fresh token, which is then returned as is.
    pub async fn refresh_stale(&self, stale: &str) -> Result<String, TvdbError> {
        self.refresh_token_unless(Some(stale)).await
    }

    /// Handles every `:refresh_token` message whose time has come, in order.
    pub async fn run_due(&self) {
        while let Some(()) = self.take_due() {
            let mut state = self.state.lock().await;
            let Some(state) = state.as_mut() else {
                continue;
            };
            match self.authenticate().await {
                Ok((token, expires_at)) => {
                    tracing::info!("Successfully refreshed TVDB token");
                    self.schedule_refresh(expires_at);
                    state.token = Some(token);
                }
                Err(reason) => {
                    tracing::error!("Failed to refresh TVDB token: {}", reason.inspect());
                    self.push_due(self.clock.now() + RETRY);
                    state.token = None;
                }
            }
        }
    }

    /// The job: handles refreshes as they fall due, until cancelled.
    pub async fn run(self: Arc<Self>) {
        loop {
            self.run_due().await;
            let wait = self.until_next_due();
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = self.changed.notified() => {}
            }
        }
    }

    /// How long until the refresh message (an hour when none).
    pub fn until_next_due(&self) -> Duration {
        let now = self.clock.now();
        let due = self.due.lock().unwrap_or_else(PoisonError::into_inner);
        due.map_or(Duration::from_hours(1), |at| {
            (at - now).to_std().unwrap_or(Duration::ZERO)
        })
    }

    /// The times of the refresh messages waiting (at most one).
    pub fn scheduled(&self) -> Vec<DateTime<Utc>> {
        self.due
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .copied()
            .collect()
    }

    fn take_due(&self) -> Option<()> {
        let now = self.clock.now();
        let mut due = self.due.lock().unwrap_or_else(PoisonError::into_inner);
        due.take_if(|at| *at <= now).map(|_| ())
    }

    /// Schedules a refresh at `at`, unless an earlier one is already waiting.
    fn push_due(&self, at: DateTime<Utc>) {
        {
            let mut due = self.due.lock().unwrap_or_else(PoisonError::into_inner);
            if due.is_none_or(|current| at < current) {
                *due = Some(at);
            }
        }
        self.changed.notify_one();
    }

    /// `schedule_refresh/1`.
    fn schedule_refresh(&self, expires_at: DateTime<Utc>) {
        let now = self.clock.now();
        self.push_due(now + refresh_delay(expires_at, now));
    }

    /// `authenticate/0`.
    async fn authenticate(&self) -> Result<(String, DateTime<Utc>), TvdbError> {
        let Some(key) = &self.api_key else {
            return Err(TvdbError::MissingKey);
        };
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
        let reply = match self
            .upstream
            .post_json("/login", &json!({"apikey": key}), headers)
            .await
        {
            Ok(reply) => reply,
            Err(e) => {
                tracing::error!("TVDB authentication request failed: {e}");
                return Err(TvdbError::Transport(transport_reason(&e)));
            }
        };
        let body = match decoded_body(&reply) {
            Ok(body) => body,
            Err(reason) if reason.is_empty() => return Err(TvdbError::Raised),
            Err(reason) => return Err(TvdbError::Transport(reason)),
        };
        if reply.status == 200
            && let Some(token) = body.pointer("/data/token").and_then(Value::as_str)
        {
            let expires_at = parse_token_expiry(token, self.clock.now());
            tracing::info!(
                "Successfully authenticated with TVDB, token expires at {}",
                expires_at.format("%Y-%m-%d %H:%M:%SZ")
            );
            return Ok((token.to_owned(), expires_at));
        }
        tracing::error!(
            "TVDB authentication failed with status {}: {}",
            reply.status,
            inspect::value(&body)
        );
        Err(TvdbError::Http {
            status: reply.status,
            body,
        })
    }
}

/// The delay of `schedule_refresh/1`: until an hour before `expires_at`, or a
/// minute when that is not in the future.
pub fn refresh_delay(expires_at: DateTime<Utc>, now: DateTime<Utc>) -> TimeDelta {
    let delay = expires_at - REFRESH_BEFORE_EXPIRY - now;
    if delay.num_milliseconds() > 0 {
        TimeDelta::milliseconds(delay.num_milliseconds())
    } else {
        SOON
    }
}

/// `parse_token_expiry/1`: the `exp` of the JWT's payload.
pub fn parse_token_expiry(token: &str, now: DateTime<Utc>) -> DateTime<Utc> {
    // `Base.url_decode64(payload, padding: false)`.
    const ENGINE: GeneralPurpose = GeneralPurpose::new(
        &base64::alphabet::URL_SAFE,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::RequireNone)
            .with_decode_allow_trailing_bits(true),
    );
    let fallback = now + FALLBACK_LIFETIME;
    let parts: Vec<&str> = token.split('.').collect();
    let [_, payload, _] = parts.as_slice() else {
        return fallback;
    };
    let Ok(decoded) = ENGINE.decode(payload) else {
        return fallback;
    };
    let Ok(Value::Object(claims)) = serde_json::from_slice::<Value>(&decoded) else {
        return fallback;
    };
    claims
        .get("exp")
        .and_then(Value::as_i64)
        .and_then(|exp| DateTime::from_timestamp(exp, 0))
        .unwrap_or(fallback)
}

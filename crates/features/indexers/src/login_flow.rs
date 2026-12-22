//! Logging in to a Cardigann indexer by hand
//! (`MydiaWeb.AdminIndexersLive.LoginFlow`).
//!
//! A tracker whose login needs an image captcha or a one-time code parks its
//! definition as `needs_login`. Beginning a login answers with what the tracker
//! asks; the paused login, cookies included, stays in memory here (Elixir keeps
//! it in the page's socket) until the answers arrive or it expires.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Duration, Utc};
use mydia_net::Client;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::cardigann;
use crate::cardigann::login::{self, LoginBegin, LoginChallenge, LoginSession};
use crate::cardigann::session::{SessionManager, parse_config};
use crate::entities::cardigann_definitions;
use crate::error::IndexerError;
use crate::service::IndexersService;

const CHALLENGE_TTL: Duration = Duration::minutes(10);

/// How a login attempt went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum IndexerLoginStatus {
    LoggedIn,
    NeedsInput,
    Failed,
}

/// What the tracker asks before it lets someone in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct IndexerLoginChallenge {
    /// Names this attempt when answering it.
    pub id: Uuid,
    /// The answers it needs: `captcha`, `2facode`.
    pub fields: Vec<String>,
    /// The captcha image as a `data:` URL.
    pub image: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct IndexerLoginResult {
    pub status: IndexerLoginStatus,
    /// Set when the status is `needs_input`.
    pub challenge: Option<IndexerLoginChallenge>,
    /// Set when the status is `failed`.
    pub error: Option<String>,
}

impl IndexerLoginResult {
    fn logged_in() -> Self {
        Self {
            status: IndexerLoginStatus::LoggedIn,
            challenge: None,
            error: None,
        }
    }

    fn failed(error: impl Into<String>) -> Self {
        Self {
            status: IndexerLoginStatus::Failed,
            challenge: None,
            error: Some(error.into()),
        }
    }
}

/// The answers to a login challenge.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct IndexerLoginAnswers {
    pub challenge_id: Uuid,
    /// One answer per challenge field.
    pub answers: BTreeMap<String, String>,
}

struct PendingLogin {
    definition_id: Uuid,
    expires_at: DateTime<Utc>,
    challenge: Box<LoginChallenge>,
}

/// Logins waiting for a person's answers.
#[derive(Clone, Default)]
pub(crate) struct PendingLogins(Arc<Mutex<HashMap<Uuid, PendingLogin>>>);

impl PendingLogins {
    fn insert(&self, login: PendingLogin, now: DateTime<Utc>) -> Uuid {
        let id = Uuid::new_v4();
        let mut logins = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        logins.retain(|_, other| other.expires_at > now);
        logins.insert(id, login);
        id
    }

    /// An attempt is answered once: a tracker makes a new captcha afterwards.
    fn take(
        &self,
        id: Uuid,
        definition_id: Uuid,
        now: DateTime<Utc>,
    ) -> Option<Box<LoginChallenge>> {
        let mut logins = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let login = logins.remove(&id)?;
        (login.definition_id == definition_id && login.expires_at > now).then_some(login.challenge)
    }
}

impl IndexersService {
    /// Starts logging in to a definition. A login that needs no person
    /// finishes at once.
    pub async fn begin_definition_login(
        &self,
        id: &str,
    ) -> Result<IndexerLoginResult, IndexerError> {
        let model = self.definitions().get_model(id).await?;
        let Ok(parsed) = cardigann::parse_definition(&model.definition) else {
            return Ok(IndexerLoginResult::failed(
                "Could not read this indexer's definition",
            ));
        };
        let net = self.net();
        let config = parse_config(&model);
        match login::begin(&net, &parsed, &config, model.active_link.as_deref()).await {
            Ok(LoginBegin::Session(session)) => Ok(self.finish_login(&net, &model, &session).await),
            Ok(LoginBegin::NeedsInput(challenge)) => {
                let now = self.now();
                let image = challenge.image.as_ref().map(|image| {
                    let kind = challenge.image_type.as_deref().unwrap_or("image/png");
                    format!("data:{kind};base64,{}", STANDARD.encode(image))
                });
                let fields = challenge.fields.clone();
                let id = self.pending_logins.insert(
                    PendingLogin {
                        definition_id: model.id.0,
                        expires_at: now + CHALLENGE_TTL,
                        challenge,
                    },
                    now,
                );
                Ok(IndexerLoginResult {
                    status: IndexerLoginStatus::NeedsInput,
                    challenge: Some(IndexerLoginChallenge { id, fields, image }),
                    error: None,
                })
            }
            Err(error) => Ok(IndexerLoginResult::failed(error.to_string())),
        }
    }

    /// Finishes a login with a person's answers.
    pub async fn complete_definition_login(
        &self,
        id: &str,
        request: &IndexerLoginAnswers,
    ) -> Result<IndexerLoginResult, IndexerError> {
        let model = self.definitions().get_model(id).await?;
        let Some(challenge) =
            self.pending_logins
                .take(request.challenge_id, model.id.0, self.now())
        else {
            return Ok(IndexerLoginResult::failed(
                "The login request failed. Try again.",
            ));
        };
        let net = self.net();
        match login::complete(&net, &challenge, &request.answers).await {
            Ok(session) => Ok(self.finish_login(&net, &model, &session).await),
            Err(error) => Ok(IndexerLoginResult::failed(error.to_string())),
        }
    }

    async fn finish_login(
        &self,
        net: &Client,
        model: &cardigann_definitions::Model,
        session: &LoginSession,
    ) -> IndexerLoginResult {
        let sessions = SessionManager::new(self.db(), net, self.now());
        if let Err(error) = sessions.store(model, session).await {
            tracing::warn!(
                indexer = %model.indexer_id,
                %error,
                "Cardigann could not save the login session"
            );
            return IndexerLoginResult::failed("Could not save the login session");
        }
        IndexerLoginResult::logged_in()
    }
}

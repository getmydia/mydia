//! Declarative setup wizard driver (`Mydia.Plugins.Setup`,
//! `Mydia.Plugins.Setup.Session`).
//!
//! The guest decides the next screen; the host keeps the session, checks the
//! operator's answer and applies what a screen carries (credentials, approved
//! endpoints, account links). What leaves the server is a [`SetupSessionView`],
//! which has neither the credentials a screen or option carries nor the guest's
//! state.

use std::collections::{HashMap, HashSet};
use std::sync::PoisonError;

use chrono::{DateTime, TimeDelta, Utc};
use mydia_accounts::Accounts;
use mydia_core::auth::Role;
use serde::Serialize;
use serde_json::{Map, Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::account_links::{self, Mapping};
use crate::configs;
use crate::endpoints;
use crate::error::PluginError;
use crate::instances::{self, InstanceChanges, RemoteAccount};
use crate::net_gate::Endpoint;
use crate::runtime::GuestCallResult;
use crate::service::PluginsService;

/// The step a setup walk starts at: the beginning, the account mapping, or the
/// confirmation of rediscovered addresses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SetupEntryStep {
    #[default]
    Start,
    Accounts,
    ConfirmEndpoints,
}

impl SetupEntryStep {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Accounts => "accounts",
            Self::ConfirmEndpoints => "confirm-endpoints",
        }
    }
}

/// How long a walk nobody answers stays in memory. The draft instance of an
/// abandoned walk stays in the list, disabled, as in Elixir when the page goes
/// away.
const SESSION_IDLE: TimeDelta = TimeDelta::hours(1);

/// Where a setup walk stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = PluginSetupStatus)]
pub enum SetupStatus {
    Active,
    Done,
}

/// One operator's walk through an instance's setup screens, kept in memory
/// (Elixir keeps it in the modal's assigns).
#[derive(Clone)]
pub struct SetupSession {
    pub id: Uuid,
    pub slug: String,
    pub instance_id: Uuid,
    pub new_instance: bool,
    pub state_json: String,
    pub screen: Option<Value>,
    pub pending_endpoints: Vec<Endpoint>,
    pub error: Option<String>,
    pub status: SetupStatus,
}

/// A stored session. `busy` while a guest call runs for it; a cancel arriving
/// then is applied when the call lands, so its draft instance never leaks.
pub(crate) struct SetupSlot {
    session: SetupSession,
    busy: bool,
    cancelled: bool,
    touched_at: DateTime<Utc>,
}

/// A setup walk as the admin sees it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginSetupSession)]
pub struct SetupSessionView {
    pub session_id: Uuid,
    pub slug: String,
    pub instance_id: Uuid,
    pub status: SetupStatus,
    /// Shown above the screen.
    pub error: Option<String>,
    /// None when the first call already failed.
    pub screen: Option<SetupScreenView>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[schema(as = PluginSetupScreen)]
pub enum SetupScreenView {
    Choice {
        title: String,
        options: Vec<SetupOptionView>,
    },
    Form {
        title: String,
        fields: Vec<SetupFieldView>,
    },
    ExternalAuth {
        url: String,
        poll_after_seconds: u64,
        message: Option<String>,
    },
    Mapping {
        title: String,
        accounts: Vec<RemoteAccount>,
        suggestions: Vec<SetupSuggestionView>,
    },
    Done {
        summary: String,
    },
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginSetupOption)]
pub struct SetupOptionView {
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    pub badge: Option<String>,
    /// The addresses choosing this option approves.
    pub endpoints: Vec<SetupEndpointView>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginSetupEndpoint)]
pub struct SetupEndpointView {
    /// `scheme://host:port`.
    pub label: String,
    /// The host is a private or loopback address.
    pub private: bool,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginSetupField)]
pub struct SetupFieldView {
    pub key: String,
    pub label: String,
    /// `string`, `url`, `secret`, `enum` or `text`.
    pub field_type: String,
    pub required: bool,
    pub options: Vec<String>,
    /// Never set for a `secret` field.
    pub default_value: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = PluginSetupSuggestion)]
pub struct SetupSuggestionView {
    pub remote_account_id: String,
    pub user_id: String,
}

fn text(value: &Value, key: &str) -> String {
    optional_text(value, key).unwrap_or_default()
}

fn optional_text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn items<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

impl SetupScreenView {
    fn from_screen(screen: &Value) -> Option<Self> {
        let (kind, body) = screen.get("body")?.as_object()?.iter().next()?;
        Some(match kind.as_str() {
            "choice" => Self::Choice {
                title: text(body, "title"),
                options: items(body, "options")
                    .iter()
                    .map(SetupOptionView::from_option)
                    .collect(),
            },
            "form" => Self::Form {
                title: text(body, "title"),
                fields: items(body, "fields")
                    .iter()
                    .map(SetupFieldView::from_field)
                    .collect(),
            },
            "external_auth" => Self::ExternalAuth {
                url: text(body, "url"),
                poll_after_seconds: body
                    .get("poll_after_seconds")
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    .max(1),
                message: optional_text(body, "message"),
            },
            "mapping" => Self::Mapping {
                title: text(body, "title"),
                accounts: items(body, "accounts")
                    .iter()
                    .filter_map(remote_account)
                    .collect(),
                suggestions: items(body, "suggestions")
                    .iter()
                    .map(|s| SetupSuggestionView {
                        remote_account_id: text(s, "remote_account_id"),
                        user_id: text(s, "user_id"),
                    })
                    .collect(),
            },
            "done" => Self::Done {
                summary: body.as_str().unwrap_or_default().to_owned(),
            },
            _ => return None,
        })
    }
}

impl SetupOptionView {
    fn from_option(option: &Value) -> Self {
        Self {
            id: text(option, "id"),
            label: text(option, "label"),
            detail: optional_text(option, "detail"),
            badge: optional_text(option, "badge"),
            endpoints: raw_endpoints(option)
                .map(|(scheme, host, port)| match port {
                    Some(port) => {
                        let endpoint = Endpoint { scheme, host, port };
                        SetupEndpointView {
                            label: endpoint.label(),
                            private: endpoint.is_private(),
                        }
                    }
                    None => SetupEndpointView {
                        label: format!("{scheme}://{host}:?"),
                        private: false,
                    },
                })
                .collect(),
        }
    }
}

impl SetupFieldView {
    fn from_field(field: &Value) -> Self {
        let field_type = text(field, "field_type");
        Self {
            key: text(field, "key"),
            label: text(field, "label"),
            default_value: optional_text(field, "default_value").filter(|_| field_type != "secret"),
            field_type,
            required: field.get("required").and_then(Value::as_bool) == Some(true),
            options: items(field, "options")
                .iter()
                .filter_map(|o| o.as_str().map(str::to_owned))
                .collect(),
        }
    }
}

impl SetupSession {
    fn view(&self) -> SetupSessionView {
        SetupSessionView {
            session_id: self.id,
            slug: self.slug.clone(),
            instance_id: self.instance_id,
            status: self.status,
            error: self.error.clone(),
            screen: self.screen.as_ref().and_then(SetupScreenView::from_screen),
        }
    }

    fn body(&self) -> Option<&Map<String, Value>> {
        self.screen.as_ref()?.get("body")?.as_object()
    }
}

impl PluginsService {
    fn setup_slots(&self) -> std::sync::MutexGuard<'_, HashMap<Uuid, SetupSlot>> {
        self.setup_sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Marks a session busy and hands out a copy to work on.
    fn setup_begin(&self, slug: &str, id: Uuid) -> Result<SetupSession, PluginError> {
        let mut slots = self.setup_slots();
        let slot = slots
            .get_mut(&id)
            .filter(|slot| slot.session.slug == slug && !slot.cancelled)
            .ok_or_else(|| PluginError::not_found("setup session not found"))?;
        if slot.busy {
            return Err(PluginError::conflict("setup is still working"));
        }
        slot.busy = true;
        slot.touched_at = self.clock.now();
        Ok(slot.session.clone())
    }

    /// Stores the session a guest call produced, or discards it when the
    /// operator cancelled meanwhile.
    async fn setup_finish(&self, session: SetupSession) -> Result<SetupSessionView, PluginError> {
        let cancelled = {
            let mut slots = self.setup_slots();
            let cancelled = slots.get(&session.id).is_none_or(|slot| slot.cancelled);
            if cancelled || session.status == SetupStatus::Done {
                slots.remove(&session.id);
            } else if let Some(slot) = slots.get_mut(&session.id) {
                slot.session = session.clone();
                slot.busy = false;
                slot.touched_at = self.clock.now();
            }
            cancelled
        };
        if cancelled {
            self.setup_discard(&session).await?;
            return Err(PluginError::not_found("setup session not found"));
        }
        Ok(session.view())
    }

    /// Runs a setup step to its end even when the request that asked for it
    /// goes away, so a session is never left busy.
    async fn setup_run<F>(&self, step: F) -> Result<SetupSessionView, PluginError>
    where
        F: Future<Output = Result<SetupSessionView, PluginError>> + Send + 'static,
    {
        tokio::spawn(step)
            .await
            .map_err(|_| PluginError::internal("setup stopped unexpectedly"))?
    }

    /// `Setup.start/3`: without an instance it creates a disabled draft, which
    /// `done` enables and a cancel deletes.
    pub async fn setup_start(
        &self,
        slug: &str,
        instance_id: Option<Uuid>,
        name: Option<String>,
        step: SetupEntryStep,
    ) -> Result<SetupSessionView, PluginError> {
        let config = self.fetch_config(slug).await?;
        let instance = match instance_id {
            Some(id) => self.editable_instance(slug, id).await?,
            None => {
                let name = name
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or(config.name);
                instances::create(
                    &self.db,
                    slug,
                    InstanceChanges {
                        name: Some(name),
                        enabled: Some(false),
                        ..InstanceChanges::default()
                    },
                )
                .await?
            }
        };
        let session = SetupSession {
            id: Uuid::new_v4(),
            slug: slug.to_owned(),
            instance_id: instance.id,
            new_instance: instance_id.is_none(),
            state_json: "{}".to_owned(),
            screen: None,
            pending_endpoints: Vec::new(),
            error: None,
            status: SetupStatus::Active,
        };
        let now = self.clock.now();
        {
            let mut slots = self.setup_slots();
            slots.retain(|_, slot| slot.busy || now - slot.touched_at < SESSION_IDLE);
            slots.insert(
                session.id,
                SetupSlot {
                    session: session.clone(),
                    busy: true,
                    cancelled: false,
                    touched_at: now,
                },
            );
        }
        let service = self.clone();
        self.setup_run(async move {
            let session = service
                .setup_call(session, step.as_str(), &Map::new())
                .await;
            service.setup_finish(session).await
        })
        .await
    }

    /// `Setup.advance/2`: checks and applies the operator's answer, then asks
    /// the guest for the next screen.
    pub async fn setup_advance(
        &self,
        slug: &str,
        session_id: Uuid,
        input: Map<String, Value>,
    ) -> Result<SetupSessionView, PluginError> {
        let mut session = self.setup_begin(slug, session_id)?;
        let service = self.clone();
        self.setup_run(async move {
            let Some(body) = session.body().cloned() else {
                session.error = Some("Setup is not waiting for an answer.".to_owned());
                return service.setup_finish(session).await;
            };
            let step = session.screen.as_ref().map(|s| text(s, "step"));
            match service.setup_prepare(&mut session, &body, &input).await {
                Ok(guest_input) => {
                    let step = step.filter(|s| !s.is_empty());
                    session = service
                        .setup_call(session, step.as_deref().unwrap_or("start"), &guest_input)
                        .await;
                }
                Err(message) => session.error = Some(message),
            }
            service.setup_finish(session).await
        })
        .await
    }

    /// `Setup.poll/1`: asks the guest whether an external sign-in finished.
    pub async fn setup_poll(
        &self,
        slug: &str,
        session_id: Uuid,
    ) -> Result<SetupSessionView, PluginError> {
        let mut session = self.setup_begin(slug, session_id)?;
        let service = self.clone();
        self.setup_run(async move {
            if session
                .body()
                .is_some_and(|b| b.contains_key("external_auth"))
            {
                session = service.setup_call(session, "poll", &Map::new()).await;
            }
            service.setup_finish(session).await
        })
        .await
    }

    /// `Setup.cancel/1`: deletes a draft instance, or withdraws the addresses
    /// this walk approved on an existing one.
    pub async fn setup_cancel(&self, slug: &str, session_id: Uuid) -> Result<(), PluginError> {
        let session = {
            let mut slots = self.setup_slots();
            let slot = slots
                .get_mut(&session_id)
                .filter(|slot| slot.session.slug == slug)
                .ok_or_else(|| PluginError::not_found("setup session not found"))?;
            if slot.busy {
                slot.cancelled = true;
                return Ok(());
            }
            let session = slot.session.clone();
            slots.remove(&session_id);
            session
        };
        self.setup_discard(&session).await
    }

    async fn setup_discard(&self, session: &SetupSession) -> Result<(), PluginError> {
        if session.status == SetupStatus::Done {
            return Ok(());
        }
        let Some(mut instance) = instances::get(&self.db, session.instance_id).await? else {
            return Ok(());
        };
        if session.new_instance {
            return instances::delete(&self.db, &instance).await;
        }
        for endpoint in &session.pending_endpoints {
            instance = instances::remove_endpoint(&self.db, &instance, endpoint).await?;
        }
        Ok(())
    }

    #[expect(clippy::too_many_lines, reason = "one long step-by-step flow")]
    async fn setup_prepare(
        &self,
        session: &mut SetupSession,
        obj: &Map<String, Value>,
        input: &Map<String, Value>,
    ) -> Result<Map<String, Value>, String> {
        if obj.contains_key("external_auth") {
            return Err("Waiting for sign-in to finish.".to_owned());
        }
        if obj.contains_key("done") {
            return Err("Setup is already finished.".to_owned());
        }
        if let Some(choice) = obj.get("choice").and_then(Value::as_object) {
            let options = choice
                .get("options")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let option_id = input
                .get("option_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let option = options
                .iter()
                .find(|o| o.get("id").and_then(Value::as_str) == Some(option_id))
                .ok_or_else(|| "Choose one of the options.".to_owned())?;
            let wanted = option_endpoints(option)?;
            self.setup_approve(session, wanted).await?;
            self.setup_store_credentials(session, parse_credentials(option.get("credentials")))
                .await;
            let mut guest = Map::new();
            guest.insert("option_id".into(), Value::String(option_id.to_owned()));
            return Ok(guest);
        }
        if let Some(form) = obj.get("form").and_then(Value::as_object) {
            let fields = form
                .get("fields")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut values = Map::new();
            for field in &fields {
                let key = field.get("key").and_then(Value::as_str).unwrap_or_default();
                let value = match input.get(key) {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Null) | None => String::new(),
                    Some(other) => other.to_string(),
                };
                values.insert(key.to_owned(), Value::String(value));
            }
            let required = fields.iter().find_map(|field| {
                let key = field.get("key").and_then(Value::as_str).unwrap_or_default();
                let required = field.get("required").and_then(Value::as_bool) == Some(true);
                let empty = values
                    .get(key)
                    .and_then(Value::as_str)
                    .is_none_or(|v| v.trim().is_empty());
                if required && empty {
                    Some(format!(
                        "{} is required.",
                        field.get("label").and_then(Value::as_str).unwrap_or(key)
                    ))
                } else {
                    None
                }
            });
            if let Some(message) = required {
                return Err(message);
            }
            let mut url_endpoints = Vec::new();
            for field in &fields {
                if field.get("field_type").and_then(Value::as_str) == Some("url") {
                    let key = field.get("key").and_then(Value::as_str).unwrap_or_default();
                    if let Some(url) = values.get(key).and_then(Value::as_str)
                        && let Some(endpoint) = endpoints::endpoint_from_url(url)
                    {
                        url_endpoints.push(endpoint);
                    }
                }
            }
            self.setup_approve(session, url_endpoints).await?;
            self.setup_persist_declared_settings(session, &values)
                .await?;
            return Ok(values);
        }
        if let Some(mapping) = obj.get("mapping").and_then(Value::as_object) {
            let accounts = mapping
                .get("accounts")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mapping_input = input
                .get("mapping")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let mut entries = Vec::new();
            for account in &accounts {
                let Some(account_id) = account.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let Some(user_id) = mapping_input
                    .get(account_id)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .and_then(|s| Uuid::parse_str(s).ok())
                else {
                    continue;
                };
                entries.push(Mapping {
                    remote_account_id: account_id.to_owned(),
                    remote_username: account
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    user_id,
                });
            }
            let user_ids: HashSet<Uuid> = entries.iter().map(|e| e.user_id).collect();
            if user_ids.len() != entries.len() {
                return Err("Each Mydia user can be linked to one account.".to_owned());
            }
            match account_links::replace_user_links(
                &self.db,
                self.clock.as_ref(),
                session.instance_id,
                &entries,
                "admin_mapped",
            )
            .await
            {
                Ok(links) => {
                    let links = links
                        .into_iter()
                        .map(|l| {
                            json!({
                                "link_id": l.id,
                                "remote_account_id": l.external_user_id,
                                "user_id": l.user_id,
                            })
                        })
                        .collect::<Vec<_>>();
                    let mut guest = Map::new();
                    guest.insert("links".into(), Value::Array(links));
                    return Ok(guest);
                }
                Err(error) => {
                    tracing::warn!(%error, "plugin setup could not save account links");
                    return Err("The account links could not be saved.".to_owned());
                }
            }
        }
        Err("Setup returned an unexpected screen.".to_owned())
    }

    async fn setup_approve(
        &self,
        session: &mut SetupSession,
        wanted: Vec<Endpoint>,
    ) -> Result<(), String> {
        if wanted.is_empty() {
            return Ok(());
        }
        let instance = instances::get(&self.db, session.instance_id)
            .await
            .map_err(|e| e.message)?
            .ok_or_else(|| "The plugin instance could not be found.".to_owned())?;
        let new: Vec<Endpoint> = wanted
            .iter()
            .filter(|e| !instance.approved_endpoints.contains(e))
            .cloned()
            .collect();
        match instances::approve_endpoints(&self.db, &instance, wanted).await {
            Ok(_) => {
                for endpoint in new {
                    if !session.pending_endpoints.contains(&endpoint) {
                        session.pending_endpoints.push(endpoint);
                    }
                }
                Ok(())
            }
            Err(error) => {
                tracing::warn!(slug = %session.slug, %error, "plugin setup could not save an address");
                Err("The server address could not be saved.".to_owned())
            }
        }
    }

    async fn setup_store_credentials(
        &self,
        session: &SetupSession,
        credentials: Vec<(String, String)>,
    ) {
        for (role, token) in credentials {
            if matches!(role.as_str(), "owner" | "endpoint") && !token.is_empty() {
                if let Err(error) = account_links::put_credential(
                    &self.db,
                    self.clock.as_ref(),
                    session.instance_id,
                    &role,
                    &token,
                )
                .await
                {
                    tracing::warn!(slug = %session.slug, %error, "setup credential store failed");
                }
            } else {
                tracing::warn!(
                    slug = %session.slug,
                    role = %role,
                    "plugin setup returned an unusable credential role"
                );
            }
        }
    }

    async fn setup_persist_declared_settings(
        &self,
        session: &SetupSession,
        values: &Map<String, Value>,
    ) -> Result<(), String> {
        let keys = configs::get_by_slug(&self.db, &session.slug)
            .await
            .ok()
            .flatten()
            .and_then(|c| c.manifest)
            .and_then(|m| m.get("settings_schema").and_then(Value::as_array).cloned())
            .map(|schema| {
                schema
                    .iter()
                    .filter_map(|f| f.get("key").and_then(Value::as_str).map(str::to_owned))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut settings = Map::new();
        for key in keys {
            if let Some(value) = values.get(&key).and_then(Value::as_str)
                && !value.is_empty()
            {
                settings.insert(key, Value::String(value.to_owned()));
            }
        }
        if settings.is_empty() {
            return Ok(());
        }
        let instance = instances::get(&self.db, session.instance_id)
            .await
            .map_err(|e| e.message)?
            .ok_or_else(|| "The plugin instance could not be found.".to_owned())?;
        let mut merged = instance.settings.clone();
        for (k, v) in settings {
            merged.insert(k, v);
        }
        instances::update(
            &self.db,
            &instance,
            InstanceChanges {
                settings: Some(merged),
                ..InstanceChanges::default()
            },
        )
        .await
        .map_err(|e| e.message)?;
        Ok(())
    }

    async fn setup_call(
        &self,
        mut session: SetupSession,
        step: &str,
        input: &Map<String, Value>,
    ) -> SetupSession {
        let input_json = Value::Object(input.clone()).to_string();
        let screen = match self
            .invoke_setup(
                &session.slug,
                session.instance_id,
                step,
                &input_json,
                &session.state_json,
            )
            .await
        {
            Ok(GuestCallResult::Setup(screen)) => screen,
            Ok(_) => {
                session.error = Some("Setup returned an unexpected result.".to_owned());
                return session;
            }
            Err(error) => {
                tracing::warn!(slug = %session.slug, step, kind = ?error.kind, "plugin setup step failed");
                session.error = Some(error.message);
                return session;
            }
        };
        if let Err(error) = self.receive_screen(&mut session, screen).await {
            tracing::warn!(slug = %session.slug, step, %error, "plugin setup screen could not be applied");
            session.error = Some(error.message);
        }
        session
    }

    async fn receive_screen(
        &self,
        session: &mut SetupSession,
        mut screen: Value,
    ) -> Result<(), PluginError> {
        if let Some(mapping) = screen.pointer_mut("/body/mapping") {
            self.enrich_mapping(session.instance_id, mapping).await?;
        }
        self.setup_store_credentials(session, parse_credentials(screen.get("credentials")))
            .await;
        if let Value::Object(map) = &mut screen {
            map.insert("credentials".into(), json!([]));
        }
        session.state_json =
            optional_text(&screen, "next_state_json").unwrap_or_else(|| "{}".to_owned());
        session.error = optional_text(&screen, "error");
        let done = screen.pointer("/body/done").is_some();
        session.screen = Some(screen);
        if done {
            if session.new_instance
                && let Some(instance) = instances::get(&self.db, session.instance_id).await?
            {
                let changes = InstanceChanges {
                    enabled: Some(true),
                    ..InstanceChanges::default()
                };
                instances::update(&self.db, &instance, changes).await?;
            }
            session.status = SetupStatus::Done;
        }
        Ok(())
    }

    /// `Setup.enrich_mapping/2`: fills in which Mydia user each remote account
    /// probably belongs to. Per account the first rule naming a user nobody
    /// else got wins: the guest's suggestion, the existing link, the same
    /// username, and for an admin account the only Mydia admin. An empty
    /// account list becomes the accounts the plugin proposed for the instance.
    async fn enrich_mapping(
        &self,
        instance_id: Uuid,
        mapping: &mut Value,
    ) -> Result<(), PluginError> {
        let mut accounts: Vec<RemoteAccount> = items(mapping, "accounts")
            .iter()
            .filter_map(remote_account)
            .collect();
        if accounts.is_empty() {
            accounts = instances::get(&self.db, instance_id)
                .await?
                .map(|instance| instance.remote_accounts)
                .unwrap_or_default();
        }
        let users = Accounts::new(self.db.clone(), self.clock.clone(), self.events.clone())
            .list_users(None, None)
            .await?;
        let known: HashSet<Uuid> = users.iter().map(|user| user.id).collect();
        let guest: HashMap<String, Uuid> = items(mapping, "suggestions")
            .iter()
            .filter_map(|s| {
                let user = Uuid::parse_str(s.get("user_id")?.as_str()?).ok()?;
                Some((optional_text(s, "remote_account_id")?, user))
            })
            .filter(|(_, user)| known.contains(user))
            .collect();
        let linked: HashMap<String, Uuid> = account_links::list(&self.db, instance_id)
            .await?
            .into_iter()
            .filter(|link| link.role == "user")
            .filter_map(|link| Some((link.external_user_id?, link.user_id?)))
            .collect();
        let by_username: HashMap<String, Uuid> = users
            .iter()
            .filter_map(|user| Some((username_key(user.username.as_deref()?)?, user.id)))
            .collect();
        let mut admins = users.iter().filter(|user| user.role == Role::Admin);
        let sole_admin = match (admins.next(), admins.next()) {
            (Some(admin), None) => Some(admin.id),
            _ => None,
        };

        let mut taken = HashSet::new();
        let mut suggestions = Vec::new();
        for account in &accounts {
            let candidates = [
                guest.get(&account.id).copied(),
                linked.get(&account.id).copied(),
                username_key(&account.name).and_then(|key| by_username.get(&key).copied()),
                sole_admin.filter(|_| account.admin),
            ];
            if let Some(user_id) = candidates
                .into_iter()
                .flatten()
                .find(|id| !taken.contains(id))
            {
                taken.insert(user_id);
                suggestions.push(json!({
                    "remote_account_id": account.id,
                    "user_id": user_id,
                }));
            }
        }
        if let Value::Object(map) = mapping {
            map.insert("accounts".into(), json!(accounts));
            map.insert("suggestions".into(), Value::Array(suggestions));
        }
        Ok(())
    }
}

/// `UsernameIndex`'s key: trimmed and lowercased, none for a blank name.
fn username_key(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_lowercase())
}

fn remote_account(value: &Value) -> Option<RemoteAccount> {
    Some(RemoteAccount {
        id: optional_text(value, "id")?,
        name: text(value, "name"),
        admin: value.get("admin").and_then(Value::as_bool) == Some(true),
    })
}

/// An option's endpoints as the guest wrote them; no port when it is missing
/// or outside 1 to 65535.
fn raw_endpoints(option: &Value) -> impl Iterator<Item = (String, String, Option<u16>)> + '_ {
    items(option, "endpoints").iter().map(|endpoint| {
        let port = endpoint
            .get("port")
            .and_then(Value::as_u64)
            .and_then(|port| u16::try_from(port).ok())
            .filter(|port| *port > 0);
        (
            text(endpoint, "scheme").to_lowercase(),
            text(endpoint, "host").to_lowercase(),
            port,
        )
    })
}

/// The endpoints choosing `option` approves; one bad address refuses them all
/// (`Instances.approve_endpoints/2`).
fn option_endpoints(option: &Value) -> Result<Vec<Endpoint>, String> {
    raw_endpoints(option)
        .map(|(scheme, host, port)| match port {
            Some(port) if matches!(scheme.as_str(), "http" | "https") && !host.is_empty() => {
                Ok(Endpoint { scheme, host, port })
            }
            _ => Err(format!(
                "The server address {scheme}://{host}:{} is not valid. Use a full http:// or https:// address with a port between 1 and 65535.",
                port.map_or_else(|| "?".to_owned(), |port| port.to_string())
            )),
        })
        .collect()
}

fn parse_credentials(value: Option<&Value>) -> Vec<(String, String)> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let role = item.get("role")?.as_str()?.to_owned();
            let token = item.get("token")?.as_str()?.to_owned();
            Some((role, token))
        })
        .collect()
}

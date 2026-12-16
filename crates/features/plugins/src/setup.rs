//! Declarative setup wizard driver (`Mydia.Plugins.Setup`,
//! `Mydia.Plugins.Setup.Session`).

use std::collections::{HashMap, HashSet};

use mydia_accounts::Accounts;
use mydia_core::auth::Role;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::account_links::{self, Mapping, UserLinkAttrs};
use crate::configs;
use crate::endpoints;
use crate::error::{PluginError, PluginErrorType};
use crate::instances::{self, InstanceChanges, InstanceRecord, RemoteAccount};
use crate::net_gate::Endpoint;
use crate::plugin::Plugin;
use crate::runtime::GuestCallResult;
use crate::service::PluginsService;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupStatus {
    Active,
    Done,
    Cancelled,
}

impl SetupStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
        }
    }
}

/// One operator's walk through an instance's setup screens. Kept in memory
/// per LiveView request in Elixir and in the service here (process-local).
#[derive(Debug, Clone)]
pub struct SetupSession {
    pub id: Uuid,
    pub slug: String,
    pub instance_id: Uuid,
    pub new_instance: bool,
    pub step: String,
    pub state_json: String,
    pub screen: Option<Value>,
    pub pending_endpoints: Vec<Endpoint>,
    pub error: Option<String>,
    pub status: SetupStatus,
}

impl SetupSession {
    fn view(&self) -> Value {
        let mut screen = self.screen.clone().unwrap_or(Value::Null);
        if let Value::Object(map) = &mut screen {
            map.insert("credentials".into(), json!([]));
        }
        json!({
            "session_id": self.id,
            "slug": self.slug,
            "instance_id": self.instance_id,
            "step": self.step,
            "state_json": self.state_json,
            "screen": screen,
            "error": self.error,
            "status": self.status.as_str(),
        })
    }
}

impl PluginsService {
    pub(crate) fn store_setup_session(&self, session: SetupSession) {
        let mut map = self
            .setup_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.insert(session.id, session);
    }

    pub(crate) fn take_setup_session(&self, id: Uuid) -> Option<SetupSession> {
        let mut map = self
            .setup_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.remove(&id)
    }

    pub async fn setup_start(
        &self,
        slug: &str,
        instance_id: Option<Uuid>,
        name: Option<String>,
    ) -> Result<Value, PluginError> {
        let instance = match instance_id {
            Some(id) => self
                .fetch_instance_for_setup(slug, id)
                .await?,
            None => {
                let name = match name {
                    Some(name) if !name.trim().is_empty() => name,
                    _ => configs::get_by_slug(&self.db, slug)
                        .await?
                        .map_or_else(|| slug.to_owned(), |c| c.name),
                };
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
            step: "start".to_owned(),
            state_json: "{}".to_owned(),
            screen: None,
            pending_endpoints: Vec::new(),
            error: None,
            status: SetupStatus::Active,
        };
        let session = self.setup_call(session, "start", &Map::new()).await?;
        self.store_setup_session(session.clone());
        Ok(session.view())
    }

    async fn fetch_instance_for_setup(
        &self,
        slug: &str,
        id: Uuid,
    ) -> Result<InstanceRecord, PluginError> {
        instances::get_in_slug(&self.db, slug, id)
            .await?
            .ok_or_else(|| PluginError::not_found(format!("instance {id} not found for {slug}")))
    }

    pub async fn setup_advance(
        &self,
        session_id: Uuid,
        input: Map<String, Value>,
    ) -> Result<Value, PluginError> {
        let Some(mut session) = self.take_setup_session(session_id) else {
            return Err(PluginError::not_found("setup session not found"));
        };
        if session.status != SetupStatus::Active {
            session.error = Some("Setup is not waiting for an answer.".to_owned());
            self.store_setup_session(session.clone());
            return Ok(session.view());
        }
        let Some(screen) = session.screen.clone() else {
            session.error = Some("Setup is not waiting for an answer.".to_owned());
            self.store_setup_session(session.clone());
            return Ok(session.view());
        };
        let body = screen.get("body").cloned().unwrap_or(Value::Null);
        match self.setup_prepare(&mut session, &body, &input).await {
            Ok(guest_input) => {
                let step = screen
                    .get("step")
                    .and_then(Value::as_str)
                    .unwrap_or("start")
                    .to_owned();
                session = self.setup_call(session, &step, &guest_input).await?;
            }
            Err(message) => {
                session.error = Some(message);
            }
        }
        self.store_setup_session(session.clone());
        Ok(session.view())
    }

    pub async fn setup_poll(&self, session_id: Uuid) -> Result<Value, PluginError> {
        let Some(session) = self.take_setup_session(session_id) else {
            return Err(PluginError::not_found("setup session not found"));
        };
        let is_external = session
            .screen
            .as_ref()
            .and_then(|s| s.get("body"))
            .and_then(Value::as_object)
            .is_some_and(|b| b.contains_key("external_auth"));
        let session = if session.status == SetupStatus::Active && is_external {
            self.setup_call(session, "poll", &Map::new()).await?
        } else {
            session
        };
        self.store_setup_session(session.clone());
        Ok(session.view())
    }

    pub async fn setup_cancel(&self, session_id: Uuid) -> Result<(), PluginError> {
        let Some(mut session) = self.take_setup_session(session_id) else {
            return Err(PluginError::not_found("setup session not found"));
        };
        if session.status != SetupStatus::Done {
            if session.new_instance {
                if let Some(instance) = instances::get(&self.db, session.instance_id).await? {
                    instances::delete(&self.db, &instance).await?;
                }
            } else if let Some(instance) = instances::get(&self.db, session.instance_id).await? {
                let mut current = instance;
                for endpoint in &session.pending_endpoints {
                    if let Ok(updated) =
                        instances::remove_endpoint(&self.db, &current, endpoint).await
                    {
                        current = updated;
                    }
                }
            }
            session.status = SetupStatus::Cancelled;
        }
        Ok(())
    }

    async fn setup_prepare(
        &self,
        session: &mut SetupSession,
        body: &Value,
        input: &Map<String, Value>,
    ) -> Result<Map<String, Value>, String> {
        let Some(obj) = body.as_object() else {
            return Err("Setup returned an unexpected screen.".to_owned());
        };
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
            let wanted = parse_endpoints(option.get("endpoints"));
            self.setup_approve(session, wanted).await?;
            self.setup_store_credentials(
                session,
                parse_credentials(option.get("credentials")),
            )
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
                        field
                            .get("label")
                            .and_then(Value::as_str)
                            .unwrap_or(key)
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
            self.setup_persist_declared_settings(session, &values).await?;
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
            Err(error) => Err(format!(
                "The server address {} is not valid. Use a full http:// or https:// address with a port between 1 and 65535.",
                error.message
            )),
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
    ) -> Result<SetupSession, PluginError> {
        let input_json = serde_json::to_string(input).unwrap_or_else(|_| "{}".to_owned());
        match self
            .invoke_setup(
                &session.slug,
                session.instance_id,
                step,
                &input_json,
                &session.state_json,
            )
            .await
        {
            Ok(GuestCallResult::Setup(screen)) => {
                let screen = self.receive_screen(session.clone(), screen).await?;
                session.step = screen
                    .get("step")
                    .and_then(Value::as_str)
                    .unwrap_or("start")
                    .to_owned();
                session.state_json = screen
                    .get("next_state_json")
                    .and_then(Value::as_str)
                    .unwrap_or("{}")
                    .to_owned();
                session.error = screen
                    .get("error")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                self.setup_store_credentials(&session, parse_credentials(screen.get("credentials")))
                    .await;
                let mut stored = screen;
                if let Value::Object(map) = &mut stored {
                    map.insert("credentials".into(), json!([]));
                }
                session.screen = Some(stored);
                let is_done = session
                    .screen
                    .as_ref()
                    .and_then(|s| s.get("body"))
                    .and_then(Value::as_object)
                    .is_some_and(|b| b.contains_key("done"));
                if is_done {
                    if session.new_instance {
                        if let Some(instance) =
                            instances::get(&self.db, session.instance_id).await?
                        {
                            instances::update(
                                &self.db,
                                &instance,
                                InstanceChanges {
                                    enabled: Some(true),
                                    ..InstanceChanges::default()
                                },
                            )
                            .await?;
                        }
                    }
                    session.status = SetupStatus::Done;
                }
                Ok(session)
            }
            Ok(_) => {
                session.error = Some("Setup returned an unexpected result.".to_owned());
                Ok(session)
            }
            Err(error) => {
                tracing::warn!(slug = %session.slug, step, kind = ?error.kind, "plugin setup step failed");
                session.error = Some(error.message);
                Ok(session)
            }
        }
    }

    async fn receive_screen(
        &self,
        session: SetupSession,
        screen: Value,
    ) -> Result<Value, PluginError> {
        let is_mapping = screen
            .get("body")
            .and_then(Value::as_object)
            .is_some_and(|b| b.contains_key("mapping"));
        if !is_mapping {
            return Ok(screen);
        }
        let enriched = self.enrich_mapping(&session).await?;
        let mut screen = screen;
        if let Value::Object(map) = &mut screen
            && let Some(body) = map.get_mut("body")
            && let Some(mapping) = body.get_mut("mapping")
        {
            *mapping = enriched;
        }
        Ok(screen)
    }

    async fn enrich_mapping(&self, session: &SetupSession) -> Result<Value, PluginError> {
        let Some(instance) = instances::get(&self.db, session.instance_id).await? else {
            return Ok(json!({"accounts": [], "suggestions": []}));
        };
        let accounts = if instance.remote_accounts.is_empty() {
            Vec::new()
        } else {
            instance
                .remote_accounts
                .iter()
                .map(|a| RemoteAccount {
                    id: a.id.clone(),
                    name: a.name.clone(),
                    admin: a.admin,
                })
                .collect::<Vec<_>>()
        };
        let links = account_links::list(&self.db, instance.id).await?;
        let linked: HashMap<Option<String>, Uuid> = links
            .into_iter()
            .filter(|l| l.role == "user" && l.user_id.is_some() && l.external_user_id.is_some())
            .filter_map(|l| Some((l.external_user_id, l.user_id?)))
            .collect();
        let accounts_service = Accounts::new(
            self.db.clone(),
            self.clock.clone(),
            self.events.clone(),
        );
        let users = accounts_service
            .list_users(None, None)
            .await
            .map_err(|e| PluginError::internal(e.to_string()))?;
        let admins = accounts_service
            .list_users(None, Some(Role::Admin))
            .await
            .map_err(|e| PluginError::internal(e.to_string()))?;
        let sole_admin = if admins.len() == 1 {
            Some(admins[0].id)
        } else {
            None
        };
        let username_index: HashMap<String, Uuid> = users
            .iter()
            .filter_map(|u| {
                let name = u
                    .username
                    .clone()
                    .or_else(|| u.display_name.clone())
                    .or_else(|| u.email.clone())?;
                Some((name.to_lowercase(), u.id))
            })
            .collect();
        let mut taken = HashSet::new();
        let mut suggestions = Vec::new();
        // Guest suggestions are not persisted on the screen; derive from
        // existing links, username match, sole admin.
        for account in &accounts {
            let candidates = [
                linked.get(&Some(account.id.clone())).copied(),
                username_index.get(&account.name.to_lowercase()).copied(),
                if account.admin {
                    sole_admin
                } else {
                    None
                },
            ];
            let candidate = candidates
                .into_iter()
                .flatten()
                .find(|id| !taken.contains(id));
            if let Some(user_id) = candidate {
                taken.insert(user_id);
                suggestions.push(json!({
                    "remote_account_id": account.id,
                    "user_id": user_id,
                }));
            }
        }
        Ok(json!({
            "accounts": accounts,
            "suggestions": suggestions,
        }))
    }
}

fn parse_endpoints(value: Option<&Value>) -> Vec<Endpoint> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let scheme = item.get("scheme")?.as_str()?;
            let host = item.get("host")?.as_str()?;
            let port = item.get("port").cloned().unwrap_or(Value::Null);
            instances::normalize_endpoint_input(scheme, host, &port).ok()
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

/// Normalizes a screen body into the shape the setup driver expects. Kept
/// public for runtime implementations that marshal WIT `setup-screen`
/// records.
pub fn normalize_setup_screen(step: &str, body: Value, credentials: Vec<(String, String)>, next_state_json: &str, error: Option<&str>) -> Value {
    json!({
        "step": step,
        "body": body,
        "next_state_json": next_state_json,
        "credentials": credentials.into_iter().map(|(role, token)| json!({"role": role, "token": token})).collect::<Vec<_>>(),
        "error": error,
    })
}

/// Keep `Plugin` import used by helpers.
pub fn setup_supported(plugin: &Plugin) -> bool {
    plugin.setup
}

/// Keep `PluginErrorType` referenced.
pub fn setup_error(message: &str) -> PluginError {
    PluginError::new(PluginErrorType::InvalidRequest, message)
}

/// Keep `UserLinkAttrs` import used by future setup variants.
pub fn _user_link_attrs_unused() -> UserLinkAttrs {
    UserLinkAttrs::default()
}

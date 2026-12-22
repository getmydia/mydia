//! User links and account mapping (`Mydia.Settings.MediaServerUserLink`,
//! `Mydia.Settings.ServiceConfigs` user-link writes,
//! `Mydia.MediaServer.UserLinks`, `Mydia.MediaServer.Jellyfin.Users`,
//! `Mydia.MediaServer.SeedResult`, `Mydia.MediaServer.RemoteAccount`).

use std::collections::{BTreeMap, HashMap, HashSet};

use mydia_accounts::Accounts;
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, QueryOrder as _, Set,
};
use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::client::Jellyfin;
use crate::config::ServerConfig;
use crate::entities::media_server_user_links;
use crate::error::MediaServersError;
use crate::service::MediaServers;
use crate::settings;

/// One user link as the admin API shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct UserLinkView {
    pub id: Uuid,
    pub media_server_config_id: Uuid,
    pub user_id: Uuid,
    pub remote_user_id: Option<String>,
    pub remote_username: Option<String>,
    pub access_token: Option<String>,
    pub enabled: bool,
    pub inserted_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

impl From<media_server_user_links::Model> for UserLinkView {
    fn from(m: media_server_user_links::Model) -> Self {
        Self {
            id: m.id.0,
            media_server_config_id: m.media_server_config_id.0,
            user_id: m.user_id.0,
            remote_user_id: m.remote_user_id,
            remote_username: m.remote_username,
            access_token: m.access_token,
            enabled: m.enabled,
            inserted_at: m.inserted_at.get(),
            updated_at: m.updated_at.get(),
        }
    }
}

impl UserLinkView {
    /// `MediaServerUserLink.display_name/1`.
    pub fn display_name(&self) -> String {
        if let Some(name) = self.remote_username.as_deref().filter(|s| !s.is_empty()) {
            return name.to_owned();
        }
        if let Some(id) = self.remote_user_id.as_deref().filter(|s| !s.is_empty()) {
            return id.to_owned();
        }
        "an existing mapping".to_owned()
    }
}

/// A create/upsert body for a user link.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct LinkInput {
    pub user_id: Option<Uuid>,
    pub remote_user_id: Option<String>,
    pub remote_username: Option<String>,
    pub access_token: Option<String>,
    pub enabled: Option<bool>,
}

#[allow(
    clippy::option_option,
    reason = "a PATCH body tells an absent field from a null one"
)]
fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

/// A PATCH body for a user link: absent fields stay, `null` clears.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[allow(
    clippy::option_option,
    reason = "a PATCH body tells an absent field from a null one"
)]
pub struct LinkUpdateInput {
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>, nullable)]
    pub remote_user_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>, nullable)]
    pub remote_username: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>, nullable)]
    pub access_token: Option<Option<String>>,
    pub enabled: Option<bool>,
}

/// The attributes one link write sets.
#[derive(Debug, Clone)]
pub struct LinkAttrs {
    pub user_id: Uuid,
    pub remote_user_id: Option<String>,
    pub remote_username: Option<String>,
    pub access_token: Option<String>,
    pub enabled: bool,
}

/// How `upsert_media_server_user_link/2` treats existing rows.
#[derive(Debug, Clone, Copy)]
pub struct UpsertOptions {
    /// Refuse to touch a `(config, user)` row that already exists, returning
    /// `LinkExists` (discovery/link seeding).
    pub only_new: bool,
    /// Refuse an account another user already holds (the default; only the
    /// bulk replace turns it off after checking the final set).
    pub claim_check: bool,
}

impl Default for UpsertOptions {
    fn default() -> Self {
        Self {
            only_new: false,
            claim_check: true,
        }
    }
}

/// One entry of `replace_media_server_user_links/2`.
#[derive(Debug, Clone)]
pub struct LinkEntry {
    pub user_id: Uuid,
    pub remote_user_id: Option<String>,
    pub remote_username: Option<String>,
    pub access_token: Option<String>,
    pub enabled: bool,
}

/// A remote account as the mapping picker offers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RemoteAccountView {
    pub id: String,
    pub name: Option<String>,
    /// `RemoteAccount.label/1`: the name, falling back to the id.
    pub label: String,
    pub admin: bool,
}

/// `Mydia.MediaServer.RemoteAccount`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteAccount {
    pub id: String,
    pub name: Option<String>,
    pub admin: bool,
}

impl RemoteAccount {
    pub fn label(&self) -> String {
        match self.name.as_deref() {
            Some(name) if !name.is_empty() => name.to_owned(),
            _ => self.id.clone(),
        }
    }

    fn view(&self) -> RemoteAccountView {
        RemoteAccountView {
            id: self.id.clone(),
            name: self.name.clone(),
            label: self.label(),
            admin: self.admin,
        }
    }
}

/// What one account discovery pass did (`Mydia.MediaServer.SeedResult`).
#[derive(Debug, Clone, Default)]
pub struct SeedResult {
    pub linked: Vec<UserLinkView>,
    pub already_mapped: Vec<String>,
}

fn runtime_link_error() -> MediaServersError {
    MediaServersError::ReadOnly(
        "Account mapping needs a database-managed server. Servers configured through env or YAML \
         cannot store account links."
            .into(),
    )
}

fn provider_label(server_type: &str) -> String {
    let mut chars = server_type.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn nonempty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.is_empty())
}

fn linkable_uuid(id: &str) -> Option<Uuid> {
    if settings::is_runtime_id(id) {
        return None;
    }
    Uuid::parse_str(id).ok()
}

fn unique_link_error(err: MediaServersError, provider: &str, only_new: bool) -> MediaServersError {
    let MediaServersError::Db(mydia_db::DbError::Query(db_err)) = &err else {
        return err;
    };
    let Some(sea_orm::SqlErr::UniqueConstraintViolation(message)) = db_err.sql_err() else {
        return err;
    };
    if message.contains("remote_user_id") {
        return MediaServersError::AccountAlreadyMapped(provider.to_owned());
    }
    if message.contains("user_id") {
        if only_new {
            return MediaServersError::LinkExists;
        }
        return MediaServersError::Conflict(
            "A link for this user already exists on this server".into(),
        );
    }
    err
}

impl MediaServers {
    /// Every link on a server ordered by `remote_username`
    /// (`list_media_server_user_links/1`). Runtime ids can own no rows.
    pub async fn list_links(
        &self,
        config_id: &str,
    ) -> Result<Vec<UserLinkView>, MediaServersError> {
        let Some(uuid) = linkable_uuid(config_id) else {
            return Ok(Vec::new());
        };
        let mut links: Vec<UserLinkView> = media_server_user_links::Entity::find()
            .filter(media_server_user_links::Column::MediaServerConfigId.eq(DbUuid(uuid)))
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(UserLinkView::from)
            .collect();
        links.sort_by(|a, b| {
            a.remote_username
                .cmp(&b.remote_username)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(links)
    }

    async fn list_link_models(
        &self,
        config_id: &str,
    ) -> Result<Vec<media_server_user_links::Model>, MediaServersError> {
        let Some(uuid) = linkable_uuid(config_id) else {
            return Ok(Vec::new());
        };
        Ok(media_server_user_links::Entity::find()
            .filter(media_server_user_links::Column::MediaServerConfigId.eq(DbUuid(uuid)))
            .order_by_asc(media_server_user_links::Column::RemoteUsername)
            .all(self.db.conn())
            .await?)
    }

    /// One link by `(config, user)` (`get_media_server_user_link/2`).
    pub async fn get_link(
        &self,
        config_id: &str,
        user_id: Uuid,
    ) -> Result<Option<UserLinkView>, MediaServersError> {
        let Some(uuid) = linkable_uuid(config_id) else {
            return Ok(None);
        };
        Ok(media_server_user_links::Entity::find()
            .filter(media_server_user_links::Column::MediaServerConfigId.eq(DbUuid(uuid)))
            .filter(media_server_user_links::Column::UserId.eq(DbUuid(user_id)))
            .one(self.db.conn())
            .await?
            .map(UserLinkView::from))
    }

    /// Creates or updates a link from an API body.
    pub async fn upsert_link(
        &self,
        config_id: &str,
        input: LinkInput,
        opts: UpsertOptions,
    ) -> Result<UserLinkView, MediaServersError> {
        let user_id = input
            .user_id
            .ok_or_else(|| MediaServersError::Invalid("user_id can't be blank".into()))?;
        if settings::is_runtime_id(config_id) {
            return Err(runtime_link_error());
        }
        let config = self.get_config(config_id).await?;
        let attrs = LinkAttrs {
            user_id,
            remote_user_id: nonempty(input.remote_user_id),
            remote_username: nonempty(input.remote_username),
            access_token: nonempty(input.access_token),
            enabled: input.enabled.unwrap_or(true),
        };
        let model = self.upsert_link_for_config(&config, attrs, opts).await?;
        Ok(UserLinkView::from(model))
    }

    async fn upsert_link_for_config(
        &self,
        config: &ServerConfig,
        attrs: LinkAttrs,
        opts: UpsertOptions,
    ) -> Result<media_server_user_links::Model, MediaServersError> {
        if config.read_only {
            return Err(runtime_link_error());
        }
        let Some(config_uuid) = Uuid::parse_str(&config.id).ok() else {
            return Err(runtime_link_error());
        };
        let provider = provider_label(&config.server_type);
        let config_db = DbUuid(config_uuid);
        let existing = media_server_user_links::Entity::find()
            .filter(media_server_user_links::Column::MediaServerConfigId.eq(config_db))
            .filter(media_server_user_links::Column::UserId.eq(DbUuid(attrs.user_id)))
            .one(self.db.conn())
            .await?;
        if opts.only_new && existing.is_some() {
            return Err(MediaServersError::LinkExists);
        }
        if opts.claim_check
            && let Some(remote_user_id) = attrs.remote_user_id.as_deref()
            && !remote_user_id.is_empty()
        {
            let claimed = media_server_user_links::Entity::find()
                .filter(media_server_user_links::Column::MediaServerConfigId.eq(config_db))
                .filter(media_server_user_links::Column::RemoteUserId.eq(remote_user_id))
                .filter(media_server_user_links::Column::UserId.ne(DbUuid(attrs.user_id)))
                .one(self.db.conn())
                .await?;
            if claimed.is_some() {
                return Err(MediaServersError::AccountAlreadyMapped(provider));
            }
        }
        let now = UtcSeconds::new(self.clock.now());
        let result = if let Some(model) = existing {
            let mut active = model.into_active_model();
            active.remote_user_id = Set(attrs.remote_user_id);
            active.remote_username = Set(attrs.remote_username);
            active.access_token = Set(attrs.access_token);
            active.updated_at = Set(now);
            active.update(self.db.conn()).await
        } else {
            media_server_user_links::ActiveModel {
                id: Set(DbUuid(Uuid::new_v4())),
                media_server_config_id: Set(config_db),
                user_id: Set(DbUuid(attrs.user_id)),
                remote_user_id: Set(attrs.remote_user_id),
                remote_username: Set(attrs.remote_username),
                access_token: Set(attrs.access_token),
                enabled: Set(attrs.enabled),
                inserted_at: Set(now),
                updated_at: Set(now),
            }
            .insert(self.db.conn())
            .await
        };
        result.map_err(|err| {
            unique_link_error(MediaServersError::from(err), &provider, opts.only_new)
        })
    }

    /// Changes an existing link's fields.
    pub async fn update_link(
        &self,
        config_id: &str,
        link_id: Uuid,
        input: LinkUpdateInput,
    ) -> Result<UserLinkView, MediaServersError> {
        if settings::is_runtime_id(config_id) {
            return Err(runtime_link_error());
        }
        let config = self.get_config(config_id).await?;
        let Some(config_uuid) = linkable_uuid(config_id) else {
            return Err(runtime_link_error());
        };
        let provider = provider_label(&config.server_type);
        let model = media_server_user_links::Entity::find_by_id(DbUuid(link_id))
            .one(self.db.conn())
            .await?
            .filter(|m| m.media_server_config_id.0 == config_uuid)
            .ok_or(MediaServersError::LinkNotFound)?;
        let resulting_remote = match &input.remote_user_id {
            Some(value) => nonempty(value.clone()),
            None => model.remote_user_id.clone(),
        };
        if let Some(remote_user_id) = resulting_remote.as_deref()
            && !remote_user_id.is_empty()
        {
            let claimed = media_server_user_links::Entity::find()
                .filter(
                    media_server_user_links::Column::MediaServerConfigId.eq(DbUuid(config_uuid)),
                )
                .filter(media_server_user_links::Column::RemoteUserId.eq(remote_user_id))
                .filter(media_server_user_links::Column::Id.ne(DbUuid(link_id)))
                .one(self.db.conn())
                .await?;
            if claimed.is_some() {
                return Err(MediaServersError::AccountAlreadyMapped(provider));
            }
        }
        let mut active = model.into_active_model();
        if let Some(value) = input.remote_user_id {
            active.remote_user_id = Set(nonempty(value));
        }
        if let Some(value) = input.remote_username {
            active.remote_username = Set(nonempty(value));
        }
        if let Some(value) = input.access_token {
            active.access_token = Set(nonempty(value));
        }
        if let Some(enabled) = input.enabled {
            active.enabled = Set(enabled);
        }
        active.updated_at = Set(UtcSeconds::new(self.clock.now()));
        let updated = active
            .update(self.db.conn())
            .await
            .map_err(|err| unique_link_error(MediaServersError::from(err), &provider, false))?;
        Ok(UserLinkView::from(updated))
    }

    /// Deletes one link on a server.
    pub async fn delete_link(
        &self,
        config_id: &str,
        link_id: Uuid,
    ) -> Result<(), MediaServersError> {
        let Some(config_uuid) = linkable_uuid(config_id) else {
            return Err(MediaServersError::LinkNotFound);
        };
        let model = media_server_user_links::Entity::find_by_id(DbUuid(link_id))
            .one(self.db.conn())
            .await?
            .filter(|m| m.media_server_config_id.0 == config_uuid)
            .ok_or(MediaServersError::LinkNotFound)?;
        media_server_user_links::Entity::delete_by_id(model.id)
            .exec(self.db.conn())
            .await?;
        Ok(())
    }

    /// Replaces a config's links with `entries` atomically
    /// (`replace_media_server_user_links/2`).
    pub async fn replace_links(
        &self,
        config_id: &str,
        entries: Vec<LinkEntry>,
    ) -> Result<Vec<UserLinkView>, MediaServersError> {
        if settings::is_runtime_id(config_id) {
            return Err(runtime_link_error());
        }
        let Some(config_uuid) = linkable_uuid(config_id) else {
            return Err(runtime_link_error());
        };
        let config = self.get_config(config_id).await?;
        if config.read_only {
            return Err(runtime_link_error());
        }
        let provider = provider_label(&config.server_type);
        let account_ids: Vec<String> = entries
            .iter()
            .filter_map(|e| e.remote_user_id.clone())
            .filter(|id| !id.is_empty())
            .collect();
        let unique: HashSet<&String> = account_ids.iter().collect();
        if unique.len() != account_ids.len() {
            return Err(MediaServersError::DuplicateRemoteAccount(provider));
        }
        let keep: HashSet<Uuid> = entries.iter().map(|e| e.user_id).collect();
        let now = UtcSeconds::new(self.clock.now());
        let config_db = DbUuid(config_uuid);
        let provider_for_err = provider.clone();
        let rows = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let existing = media_server_user_links::Entity::find()
                        .filter(media_server_user_links::Column::MediaServerConfigId.eq(config_db))
                        .all(txn)
                        .await?;
                    for row in &existing {
                        if !keep.contains(&row.user_id.0) {
                            media_server_user_links::Entity::delete_by_id(row.id)
                                .exec(txn)
                                .await?;
                        } else if row.remote_user_id.is_some() {
                            let mut active = row.clone().into_active_model();
                            active.remote_user_id = Set(None);
                            active.update(txn).await?;
                        }
                    }
                    let mut out = Vec::with_capacity(entries.len());
                    for entry in entries {
                        let current = media_server_user_links::Entity::find()
                            .filter(
                                media_server_user_links::Column::MediaServerConfigId.eq(config_db),
                            )
                            .filter(
                                media_server_user_links::Column::UserId.eq(DbUuid(entry.user_id)),
                            )
                            .one(txn)
                            .await?;
                        let saved = if let Some(model) = current {
                            let mut active = model.into_active_model();
                            active.remote_user_id = Set(nonempty(entry.remote_user_id));
                            active.remote_username = Set(nonempty(entry.remote_username));
                            active.access_token = Set(nonempty(entry.access_token));
                            active.updated_at = Set(now);
                            active.update(txn).await?
                        } else {
                            media_server_user_links::ActiveModel {
                                id: Set(DbUuid(Uuid::new_v4())),
                                media_server_config_id: Set(config_db),
                                user_id: Set(DbUuid(entry.user_id)),
                                remote_user_id: Set(nonempty(entry.remote_user_id)),
                                remote_username: Set(nonempty(entry.remote_username)),
                                access_token: Set(nonempty(entry.access_token)),
                                enabled: Set(entry.enabled),
                                inserted_at: Set(now),
                                updated_at: Set(now),
                            }
                            .insert(txn)
                            .await?
                        };
                        out.push(saved);
                    }
                    Ok(out)
                })
            })
            .await
            .map_err(|err| {
                unique_link_error(MediaServersError::Db(err), &provider_for_err, false)
            })?;
        Ok(rows.into_iter().map(UserLinkView::from).collect())
    }

    /// `UserLinks.list_remote_accounts/2`.
    pub async fn list_remote_accounts(
        &self,
        config: &ServerConfig,
    ) -> Result<Vec<RemoteAccount>, MediaServersError> {
        match config.server_type.as_str() {
            "jellyfin" => {
                let users = Jellyfin::direct().list_users(config).await?;
                Ok(users
                    .into_iter()
                    .map(|u| RemoteAccount {
                        id: u.id,
                        name: u.name,
                        admin: false,
                    })
                    .collect())
            }
            other => Err(MediaServersError::UnsupportedProvider(other.to_owned())),
        }
    }

    /// The accounts a server reports, as the mapping picker shows them.
    pub async fn list_remote_account_views(
        &self,
        config: &ServerConfig,
    ) -> Result<Vec<RemoteAccountView>, MediaServersError> {
        Ok(self
            .list_remote_accounts(config)
            .await?
            .into_iter()
            .map(|a| a.view())
            .collect())
    }

    /// `UserLinks.discover/2`: links every remote account whose name matches
    /// a Mydia username, leaving hand-made mappings alone.
    pub async fn discover(&self, config: &ServerConfig) -> Result<SeedResult, MediaServersError> {
        let remote_users = match config.server_type.as_str() {
            "jellyfin" => Jellyfin::direct().list_users(config).await?,
            other => return Err(MediaServersError::UnsupportedProvider(other.to_owned())),
        };
        let accounts = Accounts::new(self.db.clone(), self.clock.clone(), self.events.clone());
        let users = accounts.list_users(None, None).await?;
        let mut by_username: HashMap<String, Uuid> = HashMap::new();
        for user in users {
            let Some(username) = user.username.as_deref() else {
                continue;
            };
            let key = username.trim().to_lowercase();
            if !key.is_empty() {
                by_username.insert(key, user.id);
            }
        }
        let mut result = SeedResult::default();
        for remote_user in remote_users {
            let matched = remote_user
                .name
                .as_deref()
                .map(|name| name.trim().to_lowercase())
                .filter(|name| !name.is_empty())
                .and_then(|key| by_username.get(&key).copied());
            let Some(user_id) = matched else {
                continue;
            };
            let attrs = LinkAttrs {
                user_id,
                remote_user_id: nonempty(Some(remote_user.id.clone())),
                remote_username: nonempty(remote_user.name.clone()),
                access_token: None,
                enabled: true,
            };
            match self
                .upsert_link_for_config(
                    config,
                    attrs,
                    UpsertOptions {
                        only_new: true,
                        claim_check: true,
                    },
                )
                .await
            {
                Ok(link) => result.linked.push(UserLinkView::from(link)),
                Err(MediaServersError::AccountAlreadyMapped(_)) => {
                    let label = remote_user
                        .name
                        .as_deref()
                        .filter(|n| !n.is_empty())
                        .unwrap_or("an account");
                    result.already_mapped.push(label.to_owned());
                }
                Err(MediaServersError::LinkExists) => {
                    let label = match self.get_link(&config.id, user_id).await? {
                        Some(link) => link.display_name(),
                        None => "an existing mapping".to_owned(),
                    };
                    result.already_mapped.push(label);
                }
                Err(err) => return Err(err),
            }
        }
        Ok(result)
    }

    /// `UserLinks.apply_mapping/3`: replaces the server's mapping with the
    /// operator's choices, then queues a server sync if anything is linked.
    pub async fn apply_mapping(
        &self,
        config: &ServerConfig,
        mapping: BTreeMap<String, Option<Uuid>>,
    ) -> Result<Vec<UserLinkView>, MediaServersError> {
        let provider = provider_label(&config.server_type);
        let mut assigned: Vec<Uuid> = mapping.values().flatten().copied().collect();
        assigned.sort_unstable();
        assigned.dedup();
        let total = mapping.values().flatten().count();
        if assigned.len() != total {
            return Err(MediaServersError::DuplicateUser(provider));
        }
        let accounts = self.list_remote_accounts(config).await?;
        let existing = self.list_link_models(&config.id).await?;
        let by_account: HashMap<String, media_server_user_links::Model> = existing
            .into_iter()
            .filter_map(|link| Some((link.remote_user_id.clone()?, link)))
            .collect();
        let mut entries = Vec::new();
        for account in accounts {
            let Some(Some(user_id)) = mapping.get(&account.id) else {
                continue;
            };
            let token = match by_account.get(&account.id) {
                Some(link)
                    if link.user_id.0 == *user_id
                        && link.access_token.as_deref().is_some_and(|t| !t.is_empty()) =>
                {
                    link.access_token.clone()
                }
                _ => mint_token(config, &account)?,
            };
            entries.push(LinkEntry {
                user_id: *user_id,
                remote_user_id: nonempty(Some(account.id)),
                remote_username: nonempty(account.name),
                access_token: token,
                enabled: true,
            });
        }
        let links = self.replace_links(&config.id, entries).await?;
        if !links.is_empty()
            && let Err(err) = self.enqueue_watched_sync_server(&config.id).await
        {
            tracing::warn!("Could not queue watched sync after account mapping: {err}");
        }
        Ok(links)
    }
}

/// Jellyfin issues no per-user tokens; the server's API key acts for every
/// linked account.
fn mint_token(
    config: &ServerConfig,
    _account: &RemoteAccount,
) -> Result<Option<String>, MediaServersError> {
    match config.server_type.as_str() {
        "jellyfin" => Ok(None),
        other => Err(MediaServersError::UnsupportedProvider(other.to_owned())),
    }
}

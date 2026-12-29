//! Users: creation (including first-time setup), roles with the last-admin
//! guard, passwords, profile, listing and boot-time admin restore. Ports
//! `Mydia.Accounts` (users part), `Mydia.Accounts.User` and
//! `Mydia.Accounts.AdminGuard`.

use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use chrono::{DateTime, Utc};
use futures_core::future::BoxFuture;
use mydia_core::auth::{Principal, Role};
use mydia_core::clock::Clock;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_db::{Db, DbError, dialect, is_foreign_key_violation};
use mydia_events::EventBus;
use sea_orm::sea_query::{Expr, ExprTrait as _, Func, LikeExpr};
use sea_orm::{
    ActiveModelTrait as _, ActiveValue::Set, ColumnTrait as _, Condition, ConnectionTrait,
    DatabaseTransaction, DbErr, EntityTrait as _, IntoActiveModel as _, PaginatorTrait as _,
    QueryFilter as _, QueryOrder as _, QuerySelect as _, SqlErr, Statement,
};
use serde::Serialize;
use uuid::Uuid;

use crate::AccountsError;
use crate::crypto::jwt::Issuer;
use crate::crypto::password;
use crate::entities::{user_passkeys, user_recovery_codes, users};
use crate::hooks::PluginUserData;
use crate::prefs::insert_pending;

/// Whether `db` has any user. It may be asked before the migrations: a
/// database without a `users` table has none.
pub async fn any_user(db: &Db) -> Result<bool, DbError> {
    if !db.has_table("users").await? {
        return Ok(false);
    }
    let conn = db.conn();
    let statement =
        Statement::from_string(conn.get_database_backend(), "SELECT 1 FROM users LIMIT 1");
    let row = conn.query_one_raw(statement).await;
    Ok(row.map_err(DbError::Query)?.is_some())
}

const SETUP_DONE: &str = "setup already completed";
/// `AdminUsersLive.role_update_error/1`.
const LAST_ADMIN: &str = "This is the only admin. Promote another user to admin first.";
/// The flash when a delete fails (`AdminUsersLive` `delete_user`).
const DELETE_FAILED: &str = "Failed to delete user";
const TAKEN: &str = "has already been taken";
pub(crate) const BLANK: &str = "can't be blank";
const SHORT_PASSWORD: &str = "must be at least 8 characters";
const MIN_PASSWORD_CHARS: usize = 8;

/// The `accounts` service: users, preferences and restrictions. Cheap to
/// clone. REST handlers and other slices go through this, never the entities.
///
/// The instance `AccountsFeature::provide` registers in `Services` also
/// signs tokens ([`Accounts::issue_access_token`],
/// [`Accounts::issue_media_token`]); one built with [`Accounts::new`] does
/// not.
#[derive(Clone)]
pub struct Accounts {
    pub(crate) db: Db,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) events: EventBus,
    /// The Guardian signer (`server.guardian_secret_key`).
    pub(crate) issuer: Option<Arc<Issuer>>,
    /// The `PluginUserData` hook, installed once every feature is provided
    /// (`Feature::start`); shared by every clone of this service.
    plugin_user_data: Arc<OnceLock<Arc<dyn PluginUserData>>>,
    /// The `GeneratedMediaBase` override found in `Services`, for avatars.
    pub(crate) generated_base: Arc<OnceLock<PathBuf>>,
    /// Pending TOTP enrolments (`two_factor.rs`), shared by every clone.
    pub(crate) pending_totp: crate::two_factor::PendingTotp,
}

impl fmt::Debug for Accounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Accounts").finish_non_exhaustive()
    }
}

/// How an account signs in (Elixir `OidcIdentity.auth_method/1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AuthType {
    /// Has a password, or neither a password nor an OIDC identity.
    Local,
    /// OIDC only.
    Oidc,
    /// A password and an OIDC identity.
    Both,
}

/// A user as the service returns it. Credentials are not included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: Uuid,
    pub username: Option<String>,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
    pub role: Role,
    pub auth_type: AuthType,
    /// Whether the account has a local password.
    pub has_password: bool,
    pub totp_enabled: bool,
    pub last_login_at: Option<DateTime<Utc>>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One row of the admin user list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UserSummary {
    pub id: Uuid,
    pub username: Option<String>,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
    #[serde(serialize_with = "serialize_role")]
    pub role: Role,
    pub auth_type: AuthType,
    pub last_login_at: Option<DateTime<Utc>>,
    pub has_totp: bool,
    pub passkey_count: u64,
    pub inserted_at: DateTime<Utc>,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde `serialize_with` passes a reference"
)]
fn serialize_role<S: serde::Serializer>(role: &Role, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(role.as_str())
}

/// A local account to create.
#[derive(Clone)]
pub struct NewUser {
    pub username: String,
    /// Optional; a blank one is stored as none, because emails are unique.
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub role: Role,
    /// Plain-text password; `None` (or blank) creates an account without one.
    pub password: Option<String>,
}

impl fmt::Debug for NewUser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewUser")
            .field("username", &self.username)
            .field("email", &self.email)
            .field("display_name", &self.display_name)
            .field("role", &self.role)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// Profile fields a user edits. `None` leaves a field unchanged; a blank
/// string clears it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileUpdate {
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
}

/// Ecto's default `empty_values`: a whitespace-only string casts to nil.
fn present(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty())
}

/// Elixir `~r/^[^\s]+@[^\s]+$/`: no whitespace, and an `@` with at least one
/// character on each side.
pub(crate) fn valid_email(email: &str) -> bool {
    !email.chars().any(char::is_whitespace)
        && email
            .char_indices()
            .any(|(i, c)| c == '@' && i > 0 && i + 1 < email.len())
}

/// Elixir `~r/^(https?:\/\/[^\s\/]+|\/generated\/avatars\/.+)/`.
fn valid_avatar_url(url: &str) -> bool {
    let host_char = |c: char| !c.is_whitespace() && c != '/';
    if let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    {
        return rest.starts_with(host_char);
    }
    url.strip_prefix("/generated/avatars/")
        .is_some_and(|rest| rest.starts_with(|c| c != '\n'))
}

pub(crate) fn validate_password(password: &str) -> Result<(), AccountsError> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(AccountsError::invalid("password", SHORT_PASSWORD));
    }
    Ok(())
}

/// `User.changeset/2` validations, in Elixir's order. Unlike Elixir, an
/// account needs no email: Mydia never sends any.
fn validate_new_user(new: &NewUser) -> Result<(), AccountsError> {
    if new.username.trim().is_empty() {
        return Err(AccountsError::invalid("username", BLANK));
    }
    if let Some(email) = &new.email
        && !valid_email(email)
    {
        return Err(AccountsError::invalid("email", "must be a valid email"));
    }
    let len = new.username.chars().count();
    if len < 3 {
        return Err(AccountsError::invalid(
            "username",
            "should be at least 3 character(s)",
        ));
    }
    if len > 50 {
        return Err(AccountsError::invalid(
            "username",
            "should be at most 50 character(s)",
        ));
    }
    if let Some(password) = &new.password {
        validate_password(password)?;
    }
    Ok(())
}

/// Hashes off the async runtime (bcrypt cost 12 takes ~250 ms).
pub(crate) async fn hash_password(password: String) -> Result<String, AccountsError> {
    tokio::task::spawn_blocking(move || password::hash(&password))
        .await
        .map_err(|err| AccountsError::Hash(err.to_string()))?
}

/// Verifies off the async runtime. A missing hash still spends one bcrypt
/// verification (`password::verify`), so unknown users cost the same.
pub(crate) async fn verify_password(password: String, hash: Option<String>) -> bool {
    tokio::task::spawn_blocking(move || password::verify(&password, hash.as_deref()))
        .await
        .unwrap_or(false)
}

pub(crate) fn role_of(model: &users::Model) -> Role {
    // Elixir's schema default is "guest"; an unknown stored role gets the least access.
    Role::parse(&model.role).unwrap_or(Role::Guest)
}

fn auth_type(model: &users::Model) -> AuthType {
    match (model.password_hash.is_some(), model.oidc_sub.is_some()) {
        (true, true) => AuthType::Both,
        (false, true) => AuthType::Oidc,
        _ => AuthType::Local,
    }
}

pub(crate) fn to_user(model: users::Model) -> User {
    User {
        id: model.id.0,
        role: role_of(&model),
        auth_type: auth_type(&model),
        has_password: model.password_hash.is_some(),
        totp_enabled: model.totp_enabled_at.is_some(),
        last_login_at: model.last_login_at.map(UtcSeconds::get),
        inserted_at: model.inserted_at.get(),
        updated_at: model.updated_at.get(),
        username: model.username,
        email: model.email,
        display_name: model.display_name,
        avatar_url: model.avatar_url,
    }
}

fn to_summary(model: users::Model, passkey_count: u64) -> UserSummary {
    UserSummary {
        id: model.id.0,
        role: role_of(&model),
        auth_type: auth_type(&model),
        last_login_at: model.last_login_at.map(UtcSeconds::get),
        has_totp: model.totp_enabled_at.is_some(),
        passkey_count,
        inserted_at: model.inserted_at.get(),
        username: model.username,
        email: model.email,
        display_name: model.display_name,
        avatar_url: model.avatar_url,
    }
}

/// Maps a unique-index violation on `users` to Elixir's `unique_constraint`
/// error; anything else stays a database error.
fn unique_violation(err: AccountsError) -> AccountsError {
    if let AccountsError::Db(DbError::Query(db_err)) = &err
        && let Some(SqlErr::UniqueConstraintViolation(message)) = db_err.sql_err()
    {
        for field in ["username", "email"] {
            if message.contains(field) {
                return AccountsError::invalid(field, TAKEN);
            }
        }
    }
    err
}

/// True when `id` is the only admin, as stored. On Postgres the admin rows are
/// locked `FOR UPDATE` (in id order) until the transaction ends, so two admins
/// demoting each other cannot both pass; on SQLite `write_txn`'s
/// `BEGIN IMMEDIATE` already serializes writers and the lock clause is not
/// rendered.
async fn is_last_admin<C: ConnectionTrait>(conn: &C, id: Uuid) -> Result<bool, DbErr> {
    let ids: Vec<DbUuid> = users::Entity::find()
        .select_only()
        .column(users::Column::Id)
        .filter(users::Column::Role.eq(Role::Admin.as_str()))
        .order_by_asc(users::Column::Id)
        .lock_exclusive()
        .into_tuple()
        .all(conn)
        .await?;
    Ok(ids == [DbUuid(id)])
}

/// `LIKE` pattern matching `needle` anywhere, with `\` escaping wildcards.
fn contains_pattern(needle: &str) -> String {
    let mut out = String::from("%");
    for c in needle.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

type TxnFuture<'c, T> = BoxFuture<'c, Result<Result<T, AccountsError>, DbError>>;

impl Accounts {
    pub fn new(db: Db, clock: Arc<dyn Clock>, events: EventBus) -> Self {
        Self {
            db,
            clock,
            events,
            issuer: None,
            plugin_user_data: Arc::new(OnceLock::new()),
            generated_base: Arc::new(OnceLock::new()),
            pending_totp: crate::two_factor::PendingTotp::default(),
        }
    }

    /// Installs the `PluginUserData` hook found in `Services`, if any. Only
    /// the first call has an effect.
    pub fn set_plugin_user_data(&self, hook: Option<Arc<dyn PluginUserData>>) {
        if let Some(hook) = hook {
            let _ = self.plugin_user_data.set(hook);
        }
    }

    /// Stores avatars under `base` instead of the default. Only the first call
    /// has an effect.
    pub(crate) fn set_generated_base(&self, base: &mydia_config::GeneratedMediaBase) {
        let _ = self.generated_base.set(base.0.clone());
    }

    /// The same service with `hook` installed (tests and boot wiring).
    #[must_use]
    pub fn with_plugin_user_data(self, hook: Arc<dyn PluginUserData>) -> Self {
        let _ = self.plugin_user_data.set(hook);
        self
    }

    pub(crate) fn plugin_user_data(&self) -> Option<&Arc<dyn PluginUserData>> {
        self.plugin_user_data.get()
    }

    /// The same service, signing tokens with `issuer`.
    pub(crate) fn with_issuer(self, issuer: Issuer) -> Self {
        Self {
            issuer: Some(Arc::new(issuer)),
            ..self
        }
    }

    pub(crate) fn now(&self) -> UtcSeconds {
        UtcSeconds::new(self.clock.now())
    }

    /// Runs `f` in a write transaction. `f` returns `Err(_)` for a database
    /// failure (rolled back) and `Ok(Err(_))` for a refusal, which commits
    /// whatever `f` wrote so far: refuse before writing (the only exception
    /// is the default preference row, which a first read creates anyway).
    pub(crate) async fn txn<T, F>(&self, f: F) -> Result<T, AccountsError>
    where
        F: for<'c> FnOnce(&'c DatabaseTransaction) -> TxnFuture<'c, T> + Send,
        T: Send,
    {
        self.db.write_txn(f).await?
    }

    /// The number of users.
    pub async fn user_count(&self) -> Result<u64, AccountsError> {
        Ok(users::Entity::find().count(self.db.conn()).await?)
    }

    /// One user by id.
    pub async fn get_user(&self, id: Uuid) -> Result<Option<User>, AccountsError> {
        Ok(users::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .map(to_user))
    }

    /// Creates a local account (`Accounts.create_user/1`).
    pub async fn create_user(&self, new: NewUser) -> Result<User, AccountsError> {
        self.insert_user(new, false).await
    }

    /// First-time setup: creates the first account, always an admin. Refused
    /// with `Conflict("setup already completed")` once any user exists; the
    /// count and the insert share one transaction that holds the `users`
    /// insert lock, so two concurrent setups create one admin.
    pub async fn create_first_admin(&self, mut new: NewUser) -> Result<User, AccountsError> {
        if new.password.as_deref().is_none_or(|p| p.trim().is_empty()) {
            return Err(AccountsError::invalid("password", BLANK));
        }
        new.role = Role::Admin;
        self.insert_user(new, true).await
    }

    async fn insert_user(
        &self,
        mut new: NewUser,
        first_admin: bool,
    ) -> Result<User, AccountsError> {
        new.email = present(new.email);
        new.password = present(new.password);
        new.display_name = present(new.display_name);
        validate_new_user(&new)?;
        let password_hash = match new.password.take() {
            Some(password) => Some(hash_password(password).await?),
            None => None,
        };
        let now = self.now();
        let model = users::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            username: Set(Some(new.username.clone())),
            email: Set(new.email.clone()),
            password_hash: Set(password_hash),
            oidc_sub: Set(None),
            oidc_issuer: Set(None),
            role: Set(new.role.as_str().to_owned()),
            display_name: Set(new.display_name),
            avatar_url: Set(None),
            last_login_at: Set(None),
            inserted_at: Set(now),
            updated_at: Set(now),
            username_source: Set(None),
            totp_secret_encrypted: Set(None),
            totp_enabled_at: Set(None),
            totp_last_used_at: Set(None),
        };
        let (username, email) = (Some(new.username), new.email);
        self.txn(move |txn| {
            Box::pin(async move {
                if first_admin {
                    dialect::lock_table_for_insert(txn, "users").await?;
                    if users::Entity::find().count(txn).await? > 0 {
                        return Ok(Err(AccountsError::Conflict(SETUP_DONE.to_owned())));
                    }
                }
                for (field, column, value) in [
                    ("username", users::Column::Username, &username),
                    ("email", users::Column::Email, &email),
                ] {
                    let Some(value) = value else { continue };
                    let taken = users::Entity::find()
                        .filter(column.eq(value.as_str()))
                        .count(txn)
                        .await?;
                    if taken > 0 {
                        return Ok(Err(AccountsError::invalid(field, TAKEN)));
                    }
                }
                let user = model.insert(txn).await?;
                insert_pending(txn, user.id.0, now).await?;
                Ok(Ok(to_user(user)))
            })
        })
        .await
        .map_err(unique_violation)
    }

    /// Changes a user's role (admin only). Demoting the last admin is
    /// refused (`AdminGuard`).
    pub async fn set_role(
        &self,
        actor: &Principal,
        id: Uuid,
        role: Role,
    ) -> Result<User, AccountsError> {
        if !actor.is_admin() {
            return Err(AccountsError::Forbidden);
        }
        self.apply_role(id, role).await
    }

    async fn apply_role(&self, id: Uuid, role: Role) -> Result<User, AccountsError> {
        let now = self.now();
        self.txn(move |txn| {
            Box::pin(async move {
                let Some(user) = users::Entity::find_by_id(DbUuid(id)).one(txn).await? else {
                    return Ok(Err(AccountsError::NotFound));
                };
                // Any non-admin role goes through the guard, whatever the row
                // read above says: it may predate a concurrent demotion.
                if role != Role::Admin && is_last_admin(txn, id).await? {
                    return Ok(Err(AccountsError::invalid("", LAST_ADMIN)));
                }
                let mut active = user.into_active_model();
                active.role = Set(role.as_str().to_owned());
                active.updated_at = Set(now);
                Ok(Ok(to_user(active.update(txn).await?)))
            })
        })
        .await
    }

    /// Deletes a user (admin only). Refuses the actor's own account and the
    /// last admin. A user other rows still reference with `ON DELETE
    /// RESTRICT` (`media_requests.requester_id`) gives
    /// `Conflict("Failed to delete user")`.
    pub async fn delete_user(&self, actor: &Principal, id: Uuid) -> Result<(), AccountsError> {
        if actor.user_id == id {
            return Err(AccountsError::invalid(
                "",
                "You cannot delete your own account",
            ));
        }
        if !actor.is_admin() {
            return Err(AccountsError::Forbidden);
        }
        self.delete_user_inner(id, true).await
    }

    /// `Mydia.Accounts.delete_user/1` as the `mix mydia.user delete` task
    /// calls it: no actor, no own-account refusal and no last-admin guard
    /// (the task, like Elixir's context function, does not have them). A user
    /// other rows still reference with `ON DELETE RESTRICT` still gives
    /// `Conflict("Failed to delete user")`; the plugin data sweep runs after
    /// a successful delete.
    pub async fn delete_user_unguarded(&self, id: Uuid) -> Result<(), AccountsError> {
        self.delete_user_inner(id, false).await
    }

    async fn delete_user_inner(
        &self,
        id: Uuid,
        guard_last_admin: bool,
    ) -> Result<(), AccountsError> {
        let cleanup = match self.plugin_user_data() {
            Some(hook) => Some(hook.prepare_user_deletion(id).await),
            None => None,
        };
        let result = self
            .txn(move |txn| {
                Box::pin(async move {
                    let Some(user) = users::Entity::find_by_id(DbUuid(id)).one(txn).await? else {
                        return Ok(Err(AccountsError::NotFound));
                    };
                    if guard_last_admin
                        && role_of(&user) == Role::Admin
                        && is_last_admin(txn, id).await?
                    {
                        return Ok(Err(AccountsError::invalid("", DELETE_FAILED)));
                    }
                    users::Entity::delete_by_id(DbUuid(id)).exec(txn).await?;
                    Ok(Ok(()))
                })
            })
            .await;
        let result = match result {
            Err(AccountsError::Db(DbError::Query(err))) if is_foreign_key_violation(&err) => {
                Err(AccountsError::Conflict(DELETE_FAILED.to_owned()))
            }
            other => other,
        };
        if result.is_ok()
            && let (Some(hook), Some(cleanup)) = (self.plugin_user_data(), cleanup)
        {
            hook.sweep_user_cleanup(cleanup).await;
        }
        result
    }

    /// Sets a password without checking the old one (admin reset).
    pub async fn set_password(&self, id: Uuid, new_password: &str) -> Result<(), AccountsError> {
        if new_password.trim().is_empty() {
            return Err(AccountsError::invalid("password", BLANK));
        }
        validate_password(new_password)?;
        let hash = hash_password(new_password.to_owned()).await?;
        self.write_password_hash(id, hash).await
    }

    /// A user changing their own password: `current` must verify, `new` must
    /// be valid and equal `confirm`.
    pub async fn change_own_password(
        &self,
        id: Uuid,
        current: &str,
        new_password: &str,
        confirm: &str,
    ) -> Result<(), AccountsError> {
        let user = users::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(AccountsError::NotFound)?;
        if !verify_password(current.to_owned(), user.password_hash).await {
            return Err(AccountsError::invalid("", "Current password is incorrect"));
        }
        if new_password.trim().is_empty() {
            return Err(AccountsError::invalid("password", BLANK));
        }
        validate_password(new_password)?;
        if new_password != confirm {
            return Err(AccountsError::invalid(
                "password_confirmation",
                "does not match new password",
            ));
        }
        let hash = hash_password(new_password.to_owned()).await?;
        self.write_password_hash(id, hash).await
    }

    async fn write_password_hash(&self, id: Uuid, hash: String) -> Result<(), AccountsError> {
        let result = users::Entity::update_many()
            .col_expr(users::Column::PasswordHash, Expr::value(hash))
            .col_expr(users::Column::UpdatedAt, Expr::value(self.now()))
            .filter(users::Column::Id.eq(DbUuid(id)))
            .exec(self.db.conn())
            .await?;
        if result.rows_affected == 0 {
            return Err(AccountsError::NotFound);
        }
        Ok(())
    }

    /// Updates display name and avatar URL (`User.profile_changeset/2`): the
    /// avatar URL is trimmed and a blank one clears it. An uploaded avatar's
    /// file is deleted once nothing points at it.
    pub async fn update_profile(
        &self,
        id: Uuid,
        update: ProfileUpdate,
    ) -> Result<User, AccountsError> {
        let display_name = update.display_name.map(|name| present(Some(name)));
        if let Some(Some(name)) = &display_name
            && name.chars().count() > 100
        {
            return Err(AccountsError::invalid(
                "display_name",
                "should be at most 100 character(s)",
            ));
        }
        let avatar_url = update
            .avatar_url
            .map(|url| Some(url.trim().to_owned()).filter(|url| !url.is_empty()));
        if let Some(Some(url)) = &avatar_url
            && !valid_avatar_url(url)
        {
            return Err(AccountsError::invalid(
                "avatar_url",
                "must be a valid URL or local avatar path",
            ));
        }
        let user = users::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(AccountsError::NotFound)?;
        let previous = user.avatar_url.clone();
        let mut active = user.into_active_model();
        if let Some(name) = display_name {
            active.display_name = Set(name);
        }
        if let Some(url) = avatar_url {
            active.avatar_url = Set(url);
        }
        if active.is_changed() {
            active.updated_at = Set(self.now());
        }
        let updated = active.update(self.db.conn()).await?;
        if updated.avatar_url != previous {
            self.delete_avatar_file(id, previous.as_deref()).await;
        }
        Ok(to_user(updated))
    }

    /// Clears TOTP and deletes recovery codes and passkeys
    /// (`admin_reset_second_factors/1`).
    pub async fn reset_second_factors(&self, id: Uuid) -> Result<(), AccountsError> {
        let now = self.now();
        self.txn(move |txn| {
            Box::pin(async move {
                let Some(user) = users::Entity::find_by_id(DbUuid(id)).one(txn).await? else {
                    return Ok(Err(AccountsError::NotFound));
                };
                user_recovery_codes::Entity::delete_many()
                    .filter(user_recovery_codes::Column::UserId.eq(DbUuid(id)))
                    .exec(txn)
                    .await?;
                user_passkeys::Entity::delete_many()
                    .filter(user_passkeys::Column::UserId.eq(DbUuid(id)))
                    .exec(txn)
                    .await?;
                let mut active = user.into_active_model();
                active.totp_secret_encrypted = Set(None);
                active.totp_enabled_at = Set(None);
                active.totp_last_used_at = Set(None);
                active.updated_at = Set(now);
                active.update(txn).await?;
                Ok(Ok(()))
            })
        })
        .await
    }

    /// Users ordered by username. `q` matches username, email or display name
    /// case-insensitively (as a literal substring); `role` filters by role.
    pub async fn list_users(
        &self,
        q: Option<&str>,
        role: Option<Role>,
    ) -> Result<Vec<UserSummary>, AccountsError> {
        let conn = self.db.conn();
        let mut query = users::Entity::find();
        if let Some(role) = role {
            query = query.filter(users::Column::Role.eq(role.as_str()));
        }
        if let Some(q) = q.map(str::trim).filter(|q| !q.is_empty()) {
            let pattern = contains_pattern(&q.to_lowercase());
            let matches = |column: users::Column| {
                Expr::expr(Func::lower(Expr::col(column)))
                    .like(LikeExpr::new(pattern.clone()).escape('\\'))
            };
            query = query.filter(
                Condition::any()
                    .add(matches(users::Column::Username))
                    .add(matches(users::Column::Email))
                    .add(matches(users::Column::DisplayName)),
            );
        }
        let rows = query
            .order_by_asc(users::Column::Username)
            .order_by_asc(users::Column::Id)
            .all(conn)
            .await?;
        let ids: Vec<DbUuid> = rows.iter().map(|u| u.id).collect();
        let counts: Vec<(DbUuid, i64)> = if ids.is_empty() {
            Vec::new()
        } else {
            user_passkeys::Entity::find()
                .select_only()
                .column(user_passkeys::Column::UserId)
                .column_as(user_passkeys::Column::Id.count(), "n")
                .filter(user_passkeys::Column::UserId.is_in(ids))
                .group_by(user_passkeys::Column::UserId)
                .into_tuple()
                .all(conn)
                .await?
        };
        Ok(rows
            .into_iter()
            .map(|model| {
                let passkey_count = counts
                    .iter()
                    .find(|(id, _)| *id == model.id)
                    .map_or(0, |(_, n)| u64::try_from(*n).unwrap_or(0));
                to_summary(model, passkey_count)
            })
            .collect())
    }

    /// One user as a [`UserSummary`].
    pub async fn user_summary(&self, id: Uuid) -> Result<Option<UserSummary>, AccountsError> {
        let Some(model) = self.user_row(id).await? else {
            return Ok(None);
        };
        let passkeys = self.passkey_count(id).await?;
        Ok(Some(to_summary(model, passkeys)))
    }

    /// The stored row, credentials included. Crate-internal.
    pub(crate) async fn user_row(&self, id: Uuid) -> Result<Option<users::Model>, AccountsError> {
        Ok(users::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?)
    }

    pub(crate) async fn passkey_count(&self, id: Uuid) -> Result<u64, AccountsError> {
        Ok(user_passkeys::Entity::find()
            .filter(user_passkeys::Column::UserId.eq(DbUuid(id)))
            .count(self.db.conn())
            .await?)
    }

    /// Sets `last_login_at` to now.
    pub async fn record_login(&self, id: Uuid) -> Result<(), AccountsError> {
        let now = self.now();
        let result = users::Entity::update_many()
            .col_expr(users::Column::LastLoginAt, Expr::value(now))
            .col_expr(users::Column::UpdatedAt, Expr::value(now))
            .filter(users::Column::Id.eq(DbUuid(id)))
            .exec(self.db.conn())
            .await?;
        if result.rows_affected == 0 {
            return Err(AccountsError::NotFound);
        }
        Ok(())
    }

    /// Boot-time `AdminGuard.restore/0`: when users exist but no admin does,
    /// promotes the oldest account with a password. Returns the promoted
    /// user's id; `None` when nothing was needed or nobody qualifies.
    pub async fn restore_admin(&self) -> Result<Option<Uuid>, AccountsError> {
        let conn = self.db.conn();
        let admins = users::Entity::find()
            .filter(users::Column::Role.eq(Role::Admin.as_str()))
            .count(conn)
            .await?;
        if admins > 0 || self.user_count().await? == 0 {
            return Ok(None);
        }
        let oldest = users::Entity::find()
            .filter(users::Column::PasswordHash.is_not_null())
            .order_by_asc(users::Column::InsertedAt)
            .order_by_asc(users::Column::Id)
            .one(conn)
            .await?;
        let Some(oldest) = oldest else {
            tracing::warn!(
                "No admin account exists and no local account can be promoted; \
                 run `mydia-cli user set-role <user> admin` to choose one"
            );
            return Ok(None);
        };
        let promoted = self.apply_role(oldest.id.0, Role::Admin).await?;
        tracing::warn!(
            user_id = %promoted.id,
            username = promoted.username.as_deref().unwrap_or(""),
            "No admin account existed; promoted the oldest local account to admin"
        );
        Ok(Some(promoted.id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_format_matches_elixir_regex() {
        assert!(valid_email("a@b"));
        assert!(valid_email("a@b@c"));
        assert!(!valid_email("@b"));
        assert!(!valid_email("a@"));
        assert!(!valid_email("a b@c"));
        assert!(!valid_email("ab"));
    }

    #[test]
    fn avatar_url_matches_elixir_regex() {
        assert!(valid_avatar_url("https://x"));
        assert!(valid_avatar_url("http://x/y.png"));
        assert!(valid_avatar_url("/generated/avatars/a.png"));
        assert!(!valid_avatar_url("https:///x"));
        assert!(!valid_avatar_url("ftp://x"));
        assert!(!valid_avatar_url("/generated/avatars/"));
        assert!(!valid_avatar_url("javascript:alert(1)"));
    }

    #[test]
    fn like_pattern_escapes_wildcards() {
        assert_eq!(contains_pattern("a%b_c\\"), "%a\\%b\\_c\\\\%");
    }
}

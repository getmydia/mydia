//! Cardigann login sessions in `cardigann_search_sessions`
//! (`Mydia.Indexers.Cardigann.SessionManager`, `Mydia.Indexers.CardigannAuth`).

use chrono::{DateTime, Utc};
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_net::Client;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set,
    TryInsertResult,
};
use serde_json::Value;
use uuid::Uuid;

use super::ParsedDefinition;
use super::login::{self, LoginBegin, LoginSession};
use crate::entities::{cardigann_definitions, cardigann_search_sessions};
use crate::error::IndexerError;

/// `SessionManager.needs_login_error/1`.
#[must_use]
pub fn needs_login_error(name: &str) -> IndexerError {
    IndexerError::LoginRequired(format!(
        "{name} needs someone to log in from the Indexers page"
    ))
}

/// Gives searches and health checks a logged-in session for a Cardigann
/// definition.
pub struct SessionManager<'a> {
    db: &'a Db,
    net: &'a Client,
    now: DateTime<Utc>,
}

impl<'a> SessionManager<'a> {
    #[must_use]
    pub fn new(db: &'a Db, net: &'a Client, now: DateTime<Utc>) -> Self {
        Self { db, net, now }
    }

    /// `SessionManager.user_config/2`: the cookies a search sends. Logs in when
    /// there is no stored session, and parks the definition as `needs_login`
    /// when the login needs a person.
    pub async fn user_config(
        &self,
        parsed: &ParsedDefinition,
        model: &cardigann_definitions::Model,
    ) -> Result<Vec<String>, IndexerError> {
        if parsed.login.is_none() {
            return Ok(Vec::new());
        }
        if model.health_status.as_deref() == Some("needs_login") {
            return Err(needs_login_error(&model.name));
        }
        match self.stored_session(model.id).await? {
            Some(cookies) => Ok(cookies),
            None => self.login(parsed, model).await,
        }
    }

    /// `SessionManager.fresh_session/3`: drops the rejected cookies only, so a
    /// session another search stored in the meantime survives, then logs in
    /// again when nothing is stored.
    pub async fn fresh_session(
        &self,
        parsed: &ParsedDefinition,
        model: &cardigann_definitions::Model,
        rejected: &[String],
    ) -> Result<Vec<String>, IndexerError> {
        self.invalidate_session(model.id, rejected).await?;
        if let Some(cookies) = self.stored_session(model.id).await? {
            return Ok(cookies);
        }
        tracing::info!(
            indexer = %model.indexer_id,
            "Cardigann session rejected, logging in again"
        );
        self.login(parsed, model).await
    }

    async fn login(
        &self,
        parsed: &ParsedDefinition,
        model: &cardigann_definitions::Model,
    ) -> Result<Vec<String>, IndexerError> {
        let config = parse_config(model);
        match login::begin(self.net, parsed, &config, model.active_link.as_deref()).await? {
            LoginBegin::Session(session) => {
                if let Err(error) = self.store(model, &session).await {
                    tracing::warn!(
                        indexer = %model.indexer_id,
                        %error,
                        "Cardigann could not save the login session"
                    );
                }
                Ok(session.cookies)
            }
            LoginBegin::NeedsInput(_challenge) => self.park(model).await,
        }
    }

    /// `SessionManager.store/2`: one row per definition, and the definition
    /// leaves `needs_login`.
    pub async fn store(
        &self,
        model: &cardigann_definitions::Model,
        session: &LoginSession,
    ) -> Result<(), IndexerError> {
        let cookies = serde_json::to_string(&session.cookies)
            .map_err(|error| IndexerError::Internal(error.to_string()))?;
        let conn = self.db.conn();
        let existing = cardigann_search_sessions::Entity::find()
            .filter(cardigann_search_sessions::Column::CardigannDefinitionId.eq(model.id))
            .one(conn)
            .await?;
        let now = UtcSeconds::new(self.now);
        match existing {
            Some(row) => {
                let mut active: cardigann_search_sessions::ActiveModel = row.into();
                active.cookies = Set(cookies);
                active.expires_at = Set(None);
                active.updated_at = Set(now);
                active.update(conn).await?;
            }
            None => {
                cardigann_search_sessions::ActiveModel {
                    id: Set(DbUuid(Uuid::new_v4())),
                    cardigann_definition_id: Set(model.id),
                    cookies: Set(cookies),
                    expires_at: Set(None),
                    inserted_at: Set(now),
                    updated_at: Set(now),
                }
                .insert(conn)
                .await?;
            }
        }
        self.clear_needs_login(model.id).await?;
        Ok(())
    }

    /// Writes `cookies` only if the row still holds `read`, the cookies the
    /// caller started with (none for a missing or expired row), and tells
    /// whether it did. A session stored meanwhile is newer than the caller's,
    /// and one removed meanwhile was rejected.
    pub async fn store_if_unchanged(
        &self,
        model: &cardigann_definitions::Model,
        read: &[String],
        cookies: &[String],
    ) -> Result<bool, IndexerError> {
        let cookies = serde_json::to_string(cookies)
            .map_err(|error| IndexerError::Internal(error.to_string()))?;
        let conn = self.db.conn();
        let existing = cardigann_search_sessions::Entity::find()
            .filter(cardigann_search_sessions::Column::CardigannDefinitionId.eq(model.id))
            .one(conn)
            .await?;
        let now = UtcSeconds::new(self.now);
        let written = if let Some(row) = existing {
            let expired = row.expires_at.is_some_and(|at| at.get() <= self.now);
            if parse_cookies(&row.cookies) != read && !(expired && read.is_empty()) {
                return Ok(false);
            }
            let updated = cardigann_search_sessions::Entity::update_many()
                .set(cardigann_search_sessions::ActiveModel {
                    cookies: Set(cookies),
                    expires_at: Set(None),
                    updated_at: Set(now),
                    ..Default::default()
                })
                .filter(cardigann_search_sessions::Column::Id.eq(row.id))
                // The row can change between the two statements.
                .filter(cardigann_search_sessions::Column::Cookies.eq(row.cookies))
                .exec(conn)
                .await?;
            updated.rows_affected > 0
        } else {
            if !read.is_empty() {
                return Ok(false);
            }
            let row = cardigann_search_sessions::ActiveModel {
                id: Set(DbUuid(Uuid::new_v4())),
                cardigann_definition_id: Set(model.id),
                cookies: Set(cookies),
                expires_at: Set(None),
                inserted_at: Set(now),
                updated_at: Set(now),
            };
            let inserted = cardigann_search_sessions::Entity::insert(row)
                .on_conflict_do_nothing_on([
                    cardigann_search_sessions::Column::CardigannDefinitionId,
                ])
                .exec_without_returning(conn)
                .await?;
            matches!(inserted, TryInsertResult::Inserted(rows) if rows > 0)
        };
        if written {
            self.clear_needs_login(model.id).await?;
        }
        Ok(written)
    }

    /// `SessionManager.park/1`: moves the definition to `needs_login` and
    /// reports the `login_required` error. The status is written first and the
    /// stored session read after, so a session stored by a person logging in
    /// from the Indexers page never stays parked.
    pub async fn park(
        &self,
        model: &cardigann_definitions::Model,
    ) -> Result<Vec<String>, IndexerError> {
        let now = UtcSeconds::new(self.now);
        cardigann_definitions::Entity::update_many()
            .col_expr(
                cardigann_definitions::Column::HealthStatus,
                sea_orm::sea_query::Expr::value(Some("needs_login".to_owned())),
            )
            .col_expr(
                cardigann_definitions::Column::LastHealthCheckAt,
                sea_orm::sea_query::Expr::value(Some(now)),
            )
            .col_expr(
                cardigann_definitions::Column::UpdatedAt,
                sea_orm::sea_query::Expr::value(now),
            )
            .filter(cardigann_definitions::Column::Id.eq(model.id))
            .exec(self.db.conn())
            .await?;
        if let Some(cookies) = self.stored_session(model.id).await? {
            self.clear_needs_login(model.id).await?;
            return Ok(cookies);
        }
        Err(needs_login_error(&model.name))
    }

    async fn clear_needs_login(&self, definition_id: DbUuid) -> Result<(), IndexerError> {
        let now = UtcSeconds::new(self.now);
        cardigann_definitions::Entity::update_many()
            .col_expr(
                cardigann_definitions::Column::HealthStatus,
                sea_orm::sea_query::Expr::value(Some("healthy".to_owned())),
            )
            .col_expr(
                cardigann_definitions::Column::LastHealthCheckAt,
                sea_orm::sea_query::Expr::value(Some(now)),
            )
            .col_expr(
                cardigann_definitions::Column::UpdatedAt,
                sea_orm::sea_query::Expr::value(now),
            )
            .filter(cardigann_definitions::Column::Id.eq(definition_id))
            .filter(cardigann_definitions::Column::HealthStatus.eq("needs_login"))
            .exec(self.db.conn())
            .await?;
        Ok(())
    }

    /// The stored, unexpired session cookies (`CardigannAuth.get_stored_session/1`).
    pub async fn stored_session(
        &self,
        definition_id: DbUuid,
    ) -> Result<Option<Vec<String>>, IndexerError> {
        let session = cardigann_search_sessions::Entity::find()
            .filter(cardigann_search_sessions::Column::CardigannDefinitionId.eq(definition_id))
            .one(self.db.conn())
            .await?;
        let Some(session) = session else {
            return Ok(None);
        };
        if session
            .expires_at
            .as_ref()
            .is_some_and(|expires| expires.get() <= self.now)
        {
            return Ok(None);
        }
        Ok(Some(parse_cookies(&session.cookies)))
    }

    /// `CardigannAuth.invalidate_session/2`: drops the row only while it still
    /// holds `rejected` cookies.
    pub async fn invalidate_session(
        &self,
        definition_id: DbUuid,
        rejected: &[String],
    ) -> Result<(), IndexerError> {
        let session = cardigann_search_sessions::Entity::find()
            .filter(cardigann_search_sessions::Column::CardigannDefinitionId.eq(definition_id))
            .one(self.db.conn())
            .await?;
        let Some(session) = session else {
            return Ok(());
        };
        if parse_cookies(&session.cookies) != rejected {
            return Ok(());
        }
        self.delete_unchanged(&session).await
    }

    /// Deletes the row only while it holds the cookies that were read: storing a
    /// session keeps the row's id, so one a person stores in between would go
    /// with it.
    async fn delete_unchanged(
        &self,
        read: &cardigann_search_sessions::Model,
    ) -> Result<(), IndexerError> {
        cardigann_search_sessions::Entity::delete_many()
            .filter(cardigann_search_sessions::Column::Id.eq(read.id))
            .filter(cardigann_search_sessions::Column::Cookies.eq(read.cookies.as_str()))
            .exec(self.db.conn())
            .await?;
        Ok(())
    }
}

pub(crate) fn parse_config(model: &cardigann_definitions::Model) -> Value {
    model
        .config
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or_else(|| serde_json::json!({}))
}

/// A stored session row holds `"name=value"` strings or cookie maps; anything
/// unusable is dropped (`SessionCookies.normalize_cookie/1`).
fn parse_cookies(raw: &str) -> Vec<String> {
    if let Ok(cookies) = serde_json::from_str::<Vec<String>>(raw) {
        return cookies;
    }
    serde_json::from_str::<Vec<Value>>(raw)
        .map(|cookies| {
            cookies
                .into_iter()
                .filter_map(|cookie| match cookie {
                    Value::String(text) => Some(text),
                    Value::Object(map) => {
                        let name = map.get("name")?.as_str()?;
                        let value = map.get("value").and_then(Value::as_str)?;
                        Some(format!("{name}={value}"))
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]

    use mydia_db::harness::{TestDb, backends};

    use super::*;

    #[tokio::test]
    async fn a_session_stored_after_the_read_survives_the_delete() {
        for backend in backends() {
            let db = TestDb::migrated(backend).await;
            let conn = db.db().conn();
            let now = UtcSeconds::new(Utc::now());
            let model = cardigann_definitions::ActiveModel {
                id: Set(DbUuid(Uuid::new_v4())),
                indexer_id: Set("quill".to_owned()),
                name: Set("Quill".to_owned()),
                r#type: Set("private".to_owned()),
                links: Set("{}".to_owned()),
                capabilities: Set("{}".to_owned()),
                definition: Set(String::new()),
                schema_version: Set("v11".to_owned()),
                enabled: Set(true),
                in_library: Set(true),
                inserted_at: Set(now),
                updated_at: Set(now),
                ..Default::default()
            };
            let model = model.insert(conn).await.unwrap();
            let net = Client::direct();
            let sessions = SessionManager::new(db.db(), &net, now.get());
            let store = async |cookie: &str| {
                let session = LoginSession {
                    cookies: vec![cookie.to_owned()],
                    method: None,
                };
                sessions.store(&model, &session).await.unwrap();
            };
            let row = async || {
                let rows = cardigann_search_sessions::Entity::find();
                rows.one(conn).await.unwrap()
            };

            store("sid=rejected").await;
            let read = row().await.unwrap();
            store("sid=newer").await;
            sessions.delete_unchanged(&read).await.unwrap();
            let kept = row().await.unwrap();
            assert_eq!(parse_cookies(&kept.cookies), ["sid=newer"]);

            sessions.delete_unchanged(&kept).await.unwrap();
            assert_eq!(row().await, None);
        }
    }
}

//! `POST /api/v1/media/:id/match`: manually matching a media item to a
//! provider id (`MydiaWeb.Api.MediaController.match/2` and its metadata
//! update + episode refresh).

use mydia_core::auth::{AuthMethod, Principal};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::activity::{ActivityRecord, Severity};
use sea_orm::{ActiveModelTrait as _, EntityTrait as _, IntoActiveModel as _, Set};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::edits::ItemUpdated;
use crate::entities::media_items;
use crate::{Library, scope};

/// Request fields of `POST /api/v1/media/:id/match`.
#[derive(Debug, Clone, Default)]
pub struct MatchMediaInput {
    /// `provider_id` as sent: a string or a JSON integer.
    pub provider_id: Option<Value>,
    /// `provider_type` as sent: `tmdb` (the default), `tvdb`, or invalid.
    pub provider_type: Option<Value>,
    /// For TV shows, re-fetch episodes after the match (default true).
    pub fetch_episodes: bool,
}

impl MatchMediaInput {
    pub fn from_body(body: &Value) -> Self {
        let object = body.as_object();
        let fetch_episodes = object
            .and_then(|o| o.get("fetch_episodes"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        Self {
            provider_id: object.and_then(|o| o.get("provider_id")).cloned(),
            provider_type: object.and_then(|o| o.get("provider_type")).cloned(),
            fetch_episodes,
        }
    }
}

/// Why `Library::match_media` refused or failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MatchMediaError {
    #[error("You do not have permission to modify media items")]
    NotAllowed,
    #[error("provider_id is required")]
    ProviderIdRequired,
    #[error("invalid provider_type, must be 'tmdb' or 'tvdb'")]
    InvalidProviderType,
    #[error("Media item not found")]
    NotFound,
    #[error("provider_id must be numeric")]
    InvalidProviderId,
    #[error("This title is outside what your account is allowed to access.")]
    Restricted,
    #[error("{0}")]
    FetchFailed(String),
    #[error("{0}")]
    UpdateFailed(String),
}

fn actor_type(p: &Principal) -> &'static str {
    if p.method == AuthMethod::LibraryEnvKey {
        "system"
    } else {
        "user"
    }
}

fn actor_id(p: &Principal) -> String {
    if p.method == AuthMethod::LibraryEnvKey {
        "library_api_key".to_owned()
    } else {
        p.user_id.to_string()
    }
}

pub(crate) fn min_age(rating: Option<&str>) -> Option<i32> {
    let raw = rating?;
    let normalized = raw.trim().to_uppercase();
    if normalized.is_empty() {
        return None;
    }
    match normalized.as_str() {
        "G" | "TV-Y" | "TV-G" | "U" => Some(0),
        "TV-Y7" => Some(7),
        "PG" | "TV-PG" => Some(8),
        "12" | "12A" | "PG12" | "PG-12" => Some(12),
        "PG-13" | "13+" => Some(13),
        "TV-14" => Some(14),
        "15" | "R15+" | "R-15" | "MA15+" | "M" => Some(15),
        "16+" => Some(16),
        "R" | "TV-MA" | "17+" => Some(17),
        "NC-17" | "18" | "R18" | "18+" | "R18+" | "R-18" => Some(18),
        other => {
            let age = other.parse::<i32>().ok()?;
            (0..=21).contains(&age).then_some(age)
        }
    }
}

pub(crate) fn metadata_value(meta: &str) -> Value {
    serde_json::from_str(meta).unwrap_or(Value::Null)
}

fn year_from_metadata(meta: &Value, fallback: Option<i32>) -> Option<i32> {
    for key in ["release_date", "first_air_date"] {
        if let Some(year) = meta
            .get(key)
            .and_then(Value::as_str)
            .and_then(|s| s.get(..4))
            .and_then(|s| s.parse::<i32>().ok())
        {
            return Some(year);
        }
    }
    meta.get("year")
        .and_then(Value::as_i64)
        .and_then(|y| i32::try_from(y).ok())
        .or(fallback)
}

fn parse_provider_type(value: Option<&Value>) -> Result<&'static str, MatchMediaError> {
    match value {
        None | Some(Value::Null) => Ok("tmdb"),
        Some(Value::String(s)) if s == "tmdb" => Ok("tmdb"),
        Some(Value::String(s)) if s == "tvdb" => Ok("tvdb"),
        _ => Err(MatchMediaError::InvalidProviderType),
    }
}

fn parse_provider_id(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64().filter(|id| *id > 0),
        Value::String(s) => {
            if s.is_empty() || !s.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            s.parse::<i64>().ok().filter(|id| *id > 0)
        }
        _ => None,
    }
}

impl Library {
    /// `POST /api/v1/media/:id/match` at the service layer. The returned
    /// `Value` is `MediaController.serialize_media_item/1`'s object.
    #[expect(
        clippy::too_many_lines,
        clippy::similar_names,
        reason = "one controller action port; TMDB and TVDB ids are distinct"
    )]
    pub async fn match_media(
        &self,
        p: &Principal,
        id: &str,
        input: &MatchMediaInput,
    ) -> Result<Value, MatchMediaError> {
        if !p.can_edit_media() {
            return Err(MatchMediaError::NotAllowed);
        }
        match input.provider_id.as_ref() {
            None | Some(Value::Null) => return Err(MatchMediaError::ProviderIdRequired),
            Some(Value::String(s)) if s.is_empty() => {
                return Err(MatchMediaError::ProviderIdRequired);
            }
            Some(_) => {}
        }
        let provider_type = parse_provider_type(input.provider_type.as_ref())?;
        let id = Uuid::parse_str(id).map_err(|_| MatchMediaError::NotFound)?;
        let item = scope::restrict(media_items::Entity::find_by_id(DbUuid(id)), p)
            .one(self.db.conn())
            .await
            .map_err(|e| MatchMediaError::UpdateFailed(e.to_string()))?
            .ok_or(MatchMediaError::NotFound)?;
        let provider_id = parse_provider_id(
            input
                .provider_id
                .as_ref()
                .ok_or(MatchMediaError::ProviderIdRequired)?,
        )
        .ok_or(MatchMediaError::InvalidProviderId)?;
        let media_type = if item.r#type == "tv_show" {
            "tv_show"
        } else {
            "movie"
        };
        let Some(lookup) = &self.metadata else {
            return Err(MatchMediaError::FetchFailed(
                "metadata lookup unavailable".into(),
            ));
        };
        let fetched = lookup
            .fetch_by_ref(
                provider_type,
                provider_id,
                media_type,
                false,
                item.season_order.as_deref(),
            )
            .await
            .map_err(|error| MatchMediaError::FetchFailed(format!("{error:?}")))?;

        let metadata_json = fetched.metadata_json.clone();
        let meta_value = metadata_json.as_deref().map_or(Value::Null, metadata_value);
        let new_category =
            crate::maintenance::reclassify::classify(&item.r#type, metadata_json.as_deref());
        let new_age = min_age(meta_value.get("content_rating").and_then(Value::as_str));
        if !p.restrictions.is_unrestricted() {
            let candidate = media_items::Model {
                category: Some(new_category.to_owned()),
                content_rating_age: new_age,
                ..item.clone()
            };
            let visible = {
                let restrictions = &p.restrictions;
                let category_ok = restrictions
                    .allowed_categories
                    .as_ref()
                    .is_none_or(|allowed| {
                        allowed.is_empty()
                            || candidate
                                .category
                                .as_deref()
                                .is_some_and(|c| allowed.iter().any(|a| a == c))
                    });
                let age_ok = restrictions
                    .max_content_age
                    .is_none_or(|max| candidate.content_rating_age.is_some_and(|age| age <= max));
                category_ok && age_ok
            };
            if !visible {
                return Err(MatchMediaError::Restricted);
            }
        }

        let now = UtcSeconds::new(self.clock.now());
        let old_title = item.title.clone();
        let old_year = item.year;
        let old_tmdb = item.tmdb_id;
        let old_tvdb = item.tvdb_id;
        let old_metadata = item.metadata.clone();
        let new_title = if fetched.title.trim().is_empty() {
            item.title.clone()
        } else {
            fetched.title.clone()
        };
        let new_year = year_from_metadata(&meta_value, fetched.year);
        let (new_tmdb, new_tvdb) = if item.r#type == "tv_show" && provider_type == "tvdb" {
            let tvdb = i32::try_from(provider_id)
                .map_err(|_| MatchMediaError::UpdateFailed("provider id out of range".into()))?;
            (item.tmdb_id, Some(tvdb))
        } else {
            let tmdb = i32::try_from(provider_id)
                .map_err(|_| MatchMediaError::UpdateFailed("provider id out of range".into()))?;
            (Some(tmdb), item.tvdb_id)
        };
        let mut active = item.clone().into_active_model();
        active.title = Set(new_title.clone());
        active.metadata = Set(metadata_json.clone());
        if new_year.is_some() {
            active.year = Set(new_year);
        }
        active.tmdb_id = Set(new_tmdb);
        active.tvdb_id = Set(new_tvdb);
        active.content_rating_age = Set(new_age);
        active.updated_at = Set(now);
        let saved = active
            .update(self.db.conn())
            .await
            .map_err(|e| MatchMediaError::UpdateFailed(e.to_string()))?;

        let mut changes = Map::new();
        let mut put_change = |field: &str, old: Value, new: Value| {
            if old != new {
                changes.insert(field.to_owned(), json!({"old": old, "new": new}));
            }
        };
        put_change("title", json!(old_title), json!(new_title));
        put_change("year", json!(old_year), json!(saved.year));
        put_change("tmdb_id", json!(old_tmdb), json!(saved.tmdb_id));
        put_change("tvdb_id", json!(old_tvdb), json!(saved.tvdb_id));
        put_change("metadata", json!(old_metadata), json!(saved.metadata));
        let mut metadata = Map::new();
        metadata.insert("title".into(), json!(saved.title));
        metadata.insert("media_type".into(), json!(saved.r#type));
        metadata.insert("reason".into(), json!("Manually matched"));
        if !changes.is_empty() {
            metadata.insert("changes".into(), Value::Object(changes));
        }
        self.events.publish(ActivityRecord {
            category: "media".into(),
            kind: "media_item.updated".into(),
            actor_type: Some(actor_type(p).into()),
            actor_id: Some(actor_id(p)),
            resource_type: Some("media_item".into()),
            resource_id: Some(saved.id.0),
            severity: Severity::Info,
            metadata: Value::Object(metadata),
        });
        self.events.publish(ItemUpdated { id: saved.id.0 });

        if input.fetch_episodes && saved.r#type == "tv_show" {
            crate::imports::media_import::placement::refresh_episodes_once(self, &saved).await;
        }

        let body = self
            .legacy_media(p, &id.to_string())
            .await
            .map_err(|error| MatchMediaError::UpdateFailed(error.to_string()))?;
        Ok(body.get("data").cloned().unwrap_or(Value::Null))
    }
}

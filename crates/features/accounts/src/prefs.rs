//! Per-user preferences (`Mydia.Accounts.UserPreference`): a free-form JSON
//! map with defaults, merged on write. Keys this port does not know are
//! stored untouched, since Elixir may have written them.

use chrono_tz::Tz;
use mydia_db::types::{DbUuid, JsonMap};
use sea_orm::{
    ActiveModelTrait as _, ActiveValue::Set, ColumnTrait as _, ConnectionTrait, DbErr,
    EntityTrait as _, IntoActiveModel as _, QueryFilter as _, QuerySelect as _,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::entities::user_preferences;
use crate::{Accounts, AccountsError};

/// Interface languages Elixir ships: `priv/gettext/<code>/LC_MESSAGES/*.po`
/// at commit 870a9ecb0 (`Mydia.Locale.available?/1`), `en` first.
pub const LOCALES: &[&str] = &["en", "es", "pt_BR", "sr", "cnr"];

/// `UserPreference.@defaults`.
pub fn default_preferences() -> Map<String, Value> {
    let Value::Object(map) = json!({
        "metadata_language": "en",
        "interface_language": "auto",
        "theme": "system",
        "close_manual_search_after_grab": false,
        "recommendations_expanded": false,
        "discover_hide_owned": false,
        "discover_show_ignored": false,
        "hide_player": false,
        "player_banner_dismissed": false,
        "clock_format": "auto",
        "week_start": "auto",
    }) else {
        return Map::new();
    };
    map
}

/// How one preference key is validated.
enum Rule {
    /// One of these strings, checked over the merged map on every write
    /// (Elixir `validate_preference_value/3`), so a bad stored value fails too.
    OneOf(&'static [&'static str]),
    /// A JSON boolean, checked like `OneOf`.
    Bool,
    /// One of these strings, checked only when new or changed (Elixir's
    /// stale-value rule: a value a later release drops must not fail
    /// unrelated saves).
    ChangedOneOf(&'static [&'static str]),
    /// `"auto"` or one of [`LOCALES`]; only when changed.
    Language,
    /// A zone the tz database knows; only when changed.
    TimeZone,
}

/// `UserPreference.validate_preferences/1`, in Elixir's order, for the keys
/// this port validates. Not yet ported (stored unchecked): `light_theme`,
/// `dark_theme`, `discover_home_country`, `discover_streaming_services`,
/// `home_widgets`, `poster_fields`, `library_listing`; `add_quality_profile_id`
/// is not checked against quality profiles.
const RULES: &[(&str, Rule)] = &[
    ("theme", Rule::OneOf(&["system", "light", "dark"])),
    (
        "radius",
        Rule::ChangedOneOf(&["theme", "sharp", "soft", "round"]),
    ),
    (
        "metadata_language",
        Rule::OneOf(&["en", "es", "fr", "de", "it", "pt", "ja", "zh", "ko", "ru"]),
    ),
    ("interface_language", Rule::Language),
    ("close_manual_search_after_grab", Rule::Bool),
    ("recommendations_expanded", Rule::Bool),
    ("discover_hide_owned", Rule::Bool),
    ("discover_show_ignored", Rule::Bool),
    ("add_monitored", Rule::Bool),
    ("add_search_on_add", Rule::Bool),
    (
        "add_season_monitoring",
        Rule::OneOf(&["all", "first", "future", "none"]),
    ),
    ("hide_player", Rule::Bool),
    ("player_banner_dismissed", Rule::Bool),
    ("clock_format", Rule::OneOf(&["auto", "12", "24"])),
    ("week_start", Rule::OneOf(&["auto", "monday", "sunday"])),
    ("time_zone", Rule::TimeZone),
];

/// Preferences that hold a `library_paths` id; checked against the delta only.
const LIBRARY_PATH_KEYS: &[&str] = &["add_movie_library_path_id", "add_series_library_path_id"];

/// `TimeDisplay.parse_time_zone/1`: trims, drops a leading `:`, and needs a
/// zone the tz database knows.
fn valid_time_zone(value: &Value) -> bool {
    value.as_str().is_some_and(|zone| {
        let zone = zone.trim().trim_start_matches(':');
        !zone.is_empty() && zone.parse::<Tz>().is_ok()
    })
}

fn one_of(value: &Value, allowed: &[&str]) -> bool {
    value.as_str().is_some_and(|v| allowed.contains(&v))
}

/// Validates `merged` (the stored map with the delta applied) against
/// [`RULES`]; `stored` is the row as it was. A JSON `null` is skipped, as
/// Elixir skips `nil`. The message is Elixir's
/// `"invalid value for <key>: <inspect(value)>"`; a string or scalar's JSON
/// text reads the same as `inspect/1`.
fn validate(merged: &Map<String, Value>, stored: &Map<String, Value>) -> Result<(), AccountsError> {
    for (key, rule) in RULES {
        let Some(value) = merged.get(*key).filter(|v| !v.is_null()) else {
            continue;
        };
        let changed = stored.get(*key) != Some(value);
        let ok = match rule {
            Rule::OneOf(allowed) => one_of(value, allowed),
            Rule::Bool => value.is_boolean(),
            Rule::ChangedOneOf(allowed) => !changed || one_of(value, allowed),
            Rule::Language => !changed || value.as_str() == Some("auto") || one_of(value, LOCALES),
            Rule::TimeZone => !changed || valid_time_zone(value),
        };
        if !ok {
            return Err(AccountsError::invalid(
                "preferences",
                format!("invalid value for {key}: {value}"),
            ));
        }
    }
    Ok(())
}

fn with_defaults(stored: Map<String, Value>) -> Map<String, Value> {
    let mut out = default_preferences();
    out.extend(stored);
    out
}

fn stored_map(model: &user_preferences::Model) -> Map<String, Value> {
    match &model.preferences {
        Some(JsonMap(Value::Object(map))) => map.clone(),
        _ => Map::new(),
    }
}

/// The user's row, inserting one holding the defaults when missing. The
/// insert is `ON CONFLICT (user_id) DO NOTHING` and the row is always re-read,
/// so two first reads racing both succeed (Elixir
/// `insert_default_preference!/1`). `lock` takes the row `FOR UPDATE` on
/// Postgres, for a read-modify-write.
async fn ensure_row<C: ConnectionTrait>(
    conn: &C,
    user_id: Uuid,
    now: mydia_db::types::UtcSeconds,
    lock: bool,
) -> Result<user_preferences::Model, DbErr> {
    let find = || {
        let query = user_preferences::Entity::find()
            .filter(user_preferences::Column::UserId.eq(DbUuid(user_id)));
        if lock { query.lock_exclusive() } else { query }
    };
    if let Some(row) = find().one(conn).await? {
        return Ok(row);
    }
    let row = user_preferences::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        user_id: Set(DbUuid(user_id)),
        preferences: Set(Some(JsonMap(Value::Object(default_preferences())))),
        inserted_at: Set(now),
        updated_at: Set(now),
    };
    user_preferences::Entity::insert(row)
        .on_conflict_do_nothing_on([user_preferences::Column::UserId])
        .exec_without_returning(conn)
        .await?;
    find()
        .one(conn)
        .await?
        .ok_or_else(|| DbErr::RecordNotFound("user_preferences".to_owned()))
}

impl Accounts {
    /// The user's preferences: the stored map over `@defaults`. Creates the
    /// row on first read.
    pub async fn preferences(&self, user_id: Uuid) -> Result<Map<String, Value>, AccountsError> {
        let row = ensure_row(self.db.conn(), user_id, self.now(), false)
            .await
            .map_err(missing_user)?;
        Ok(with_defaults(stored_map(&row)))
    }

    /// The stored `time_zone` preference, read without creating the row (the
    /// authentication path must not write).
    pub(crate) async fn stored_time_zone(
        &self,
        user_id: Uuid,
    ) -> Result<Option<String>, AccountsError> {
        let row = user_preferences::Entity::find()
            .filter(user_preferences::Column::UserId.eq(DbUuid(user_id)))
            .one(self.db.conn())
            .await?;
        Ok(row.and_then(|row| {
            stored_map(&row)
                .get("time_zone")
                .and_then(Value::as_str)
                .map(str::to_owned)
        }))
    }

    /// Merges `delta` into the stored preferences and returns the result over
    /// `@defaults`. Validated like Elixir; `add_*_library_path_id` values in
    /// the delta must name an existing library path (`""` means inherit).
    pub async fn update_preferences(
        &self,
        user_id: Uuid,
        delta: Map<String, Value>,
    ) -> Result<Map<String, Value>, AccountsError> {
        for key in LIBRARY_PATH_KEYS {
            let id = match delta.get(*key) {
                None | Some(Value::Null) => continue,
                Some(Value::String(s)) if s.is_empty() => continue,
                Some(value) => value,
            };
            let exists = match id.as_str().and_then(|s| Uuid::parse_str(s).ok()) {
                Some(uuid) => mydia_settings::library_path_exists(&self.db, uuid).await?,
                None => false,
            };
            if !exists {
                let shown = id.as_str().map_or_else(|| id.to_string(), str::to_owned);
                return Err(AccountsError::invalid(
                    "preferences",
                    format!("unknown {key}: {shown}"),
                ));
            }
        }
        let now = self.now();
        self.txn(move |txn| {
            Box::pin(async move {
                let row = ensure_row(txn, user_id, now, true).await?;
                let stored = stored_map(&row);
                let mut merged = stored.clone();
                merged.extend(delta);
                if let Err(err) = validate(&merged, &stored) {
                    return Ok(Err(err));
                }
                let mut active = row.into_active_model();
                active.preferences = Set(Some(JsonMap(Value::Object(merged.clone()))));
                active.updated_at = Set(now);
                active.update(txn).await?;
                Ok(Ok(with_defaults(merged)))
            })
        })
        .await
        .map_err(|err| match err {
            AccountsError::Db(mydia_db::DbError::Query(db)) => missing_user(db),
            other => other,
        })
    }
}

/// The insert fails its foreign key when the user does not exist.
fn missing_user(err: DbErr) -> AccountsError {
    if mydia_db::is_foreign_key_violation(&err) {
        AccountsError::NotFound
    } else {
        err.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }

    #[test]
    fn stale_values_are_checked_only_when_changed() {
        let stored = obj(json!({"time_zone": "Gone/Zone", "radius": "blobby"}));
        assert!(validate(&stored, &stored).is_ok());
        let merged = obj(json!({"time_zone": "Other/Gone", "radius": "blobby"}));
        assert!(validate(&merged, &stored).is_err());
    }

    #[test]
    fn enums_are_checked_on_every_write() {
        let stored = obj(json!({"theme": "neon"}));
        assert!(validate(&stored, &stored).is_err());
        assert!(validate(&obj(json!({"theme": null})), &Map::new()).is_ok());
        assert!(validate(&obj(json!({"clock_format": "24"})), &Map::new()).is_ok());
        assert!(validate(&obj(json!({"clock_format": 24})), &Map::new()).is_err());
    }

    #[test]
    fn time_zone_parsing_matches_elixir() {
        assert!(valid_time_zone(&json!(" :Europe/Lisbon ")));
        assert!(valid_time_zone(&json!("UTC")));
        assert!(!valid_time_zone(&json!("")));
        assert!(!valid_time_zone(&json!(1)));
    }
}

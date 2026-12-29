//! Per-user preferences (`Mydia.Accounts.UserPreference`): a free-form JSON
//! map with defaults, merged on write. Keys this port does not know are
//! stored untouched, since Elixir may have written them.

use mydia_core::auth::Role;
use mydia_db::types::{DbUuid, JsonMap};
use sea_orm::{
    ActiveModelTrait as _, ActiveValue::Set, ColumnTrait as _, ConnectionTrait, DbErr,
    EntityTrait as _, IntoActiveModel as _, QueryFilter as _, QueryOrder as _, QuerySelect as _,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::entities::{user_preferences, users};
use crate::{Accounts, AccountsError};

/// Interface languages Elixir ships (owned by the `settings` slice).
pub use mydia_settings::LOCALES;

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
    /// A theme id of the slot's scheme (`Themes.valid_id?/2`); only when
    /// changed.
    ThemeSlot(&'static str),
    /// One of the curated country codes (`Countries.valid_code?/1`); only
    /// when changed.
    HomeCountry,
    /// Discover's streaming-service list; only when changed.
    StreamingServices,
    /// Unique strings from a catalogue. `poster_fields` is checked only when
    /// changed; Elixir checks `home_widgets` on every write.
    KeyList {
        allowed: &'static [&'static str],
        changed_only: bool,
    },
    /// The remembered per-page listing state; only when changed.
    LibraryListing,
    /// An RFC 3339 time; only when changed.
    Timestamp,
}

/// The plugins the web UI suggests to admins, by slug.
const PLUGIN_SUGGESTION_KEYS: &[&str] = &["assistant", "webhook-notifier"];

/// `Mydia.Accounts.HomeLayout.valid_key_strings/0`.
const HOME_WIDGET_KEYS: &[&str] = &[
    "hero",
    "library_stats",
    "system_health",
    "quick_actions",
    "recently_added",
    "shelves",
    "recently_added_movies",
    "recently_added_tv",
    "trending_movies",
    "trending_tv",
    "regional",
    "episodes",
];

/// `Mydia.Accounts.PosterFields.valid_key_strings/0`, then the fields Elixir
/// lacks (`rating` on).
const POSTER_FIELD_KEYS: &[&str] = &[
    "playback",
    "quality",
    "status",
    "category",
    "year",
    "episodes",
    "content_rating",
    "show_status",
    "rating",
    "runtime",
    "genres",
    "size",
    "next_airing",
    "added",
];

/// `Mydia.Metadata.Countries` codes.
const COUNTRIES: &[&str] = &[
    "AR", "AU", "AT", "BE", "BR", "CA", "CL", "CN", "CO", "CZ", "DK", "EG", "FI", "FR", "DE", "GR",
    "HK", "HU", "IS", "IN", "ID", "IR", "IE", "IL", "IT", "JP", "MX", "NL", "NZ", "NG", "NO", "PH",
    "PL", "PT", "RO", "RU", "ZA", "KR", "ES", "SE", "CH", "TW", "TH", "TR", "UA", "GB", "US",
];

/// `UserPreference.validate_preferences/1`, in Elixir's order.
const RULES: &[(&str, Rule)] = &[
    ("theme", Rule::OneOf(&["system", "light", "dark"])),
    ("light_theme", Rule::ThemeSlot("light")),
    ("dark_theme", Rule::ThemeSlot("dark")),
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
    ("discover_home_country", Rule::HomeCountry),
    ("discover_streaming_services", Rule::StreamingServices),
    ("add_monitored", Rule::Bool),
    ("add_search_on_add", Rule::Bool),
    (
        "add_season_monitoring",
        Rule::OneOf(&["all", "first", "first_episode", "future", "none"]),
    ),
    ("hide_player", Rule::Bool),
    // Not in Elixir. Neither has a default: an account without `onboarding`
    // predates it, and the web UI invites it instead of redirecting it.
    ("onboarding", Rule::OneOf(&["pending", "done"])),
    ("setup_checklist_dismissed", Rule::Bool),
    ("player_banner_dismissed", Rule::Bool),
    (
        "dismissed_plugin_suggestions",
        Rule::KeyList {
            allowed: PLUGIN_SUGGESTION_KEYS,
            changed_only: true,
        },
    ),
    ("clock_format", Rule::OneOf(&["auto", "12", "24"])),
    ("week_start", Rule::OneOf(&["auto", "monday", "sunday"])),
    ("time_zone", Rule::TimeZone),
    (
        "home_widgets",
        Rule::KeyList {
            allowed: HOME_WIDGET_KEYS,
            changed_only: false,
        },
    ),
    (
        "poster_fields",
        Rule::KeyList {
            allowed: POSTER_FIELD_KEYS,
            changed_only: true,
        },
    ),
    ("library_listing", Rule::LibraryListing),
    // Not in Elixir: the newest decision on their own requests the user has seen.
    ("requests_seen_at", Rule::Timestamp),
];

/// Preferences that hold a `library_paths` id, with the library types each
/// accepts; checked against the delta only.
const LIBRARY_PATH_KEYS: &[(&str, &[&str])] = &[
    (
        "add_movie_library_path_id",
        mydia_settings::MOVIE_LIBRARY_TYPES,
    ),
    (
        "add_series_library_path_id",
        mydia_settings::SERIES_LIBRARY_TYPES,
    ),
];

/// `TimeDisplay.parse_time_zone/1` accepts it.
fn valid_time_zone(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|zone| mydia_core::time_zone::parse(zone).is_some())
}

fn valid_timestamp(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|at| chrono::DateTime::parse_from_rfc3339(at).is_ok())
}

fn one_of(value: &Value, allowed: &[&str]) -> bool {
    value.as_str().is_some_and(|v| allowed.contains(&v))
}

/// `Themes.valid_id?/2`: the id belongs to `scheme` among the built-in and
/// custom themes.
fn valid_theme_slot(value: &Value, scheme: &str, themes: &[(String, String)]) -> bool {
    value
        .as_str()
        .is_some_and(|id| themes.iter().any(|(theme, s)| theme == id && s == scheme))
}

/// `valid_services?/1`: a list of `%{"id" => positive integer, "name" =>
/// non-blank string}` maps with unique ids.
fn valid_streaming_services(value: &Value) -> bool {
    let Some(items) = value.as_array() else {
        return false;
    };
    let mut ids = std::collections::HashSet::new();
    items.iter().all(|item| {
        let Some(object) = item.as_object() else {
            return false;
        };
        let Some(id) = object
            .get("id")
            .and_then(Value::as_u64)
            .filter(|id| *id > 0)
        else {
            return false;
        };
        let Some(name) = object.get("name").and_then(Value::as_str) else {
            return false;
        };
        !name.trim().is_empty() && ids.insert(id)
    })
}

/// `home_widgets` and `poster_fields`: a list of unique strings from
/// `allowed`.
fn valid_key_list(value: &Value, allowed: &[&str]) -> bool {
    let Some(items) = value.as_array() else {
        return false;
    };
    let mut seen = std::collections::HashSet::new();
    items.iter().all(|item| {
        item.as_str()
            .is_some_and(|key| allowed.contains(&key) && seen.insert(key))
    })
}

/// `valid_library_listing?/1`: page name to string-pair map.
fn valid_library_listing(value: &Value) -> bool {
    let Some(pages) = value.as_object() else {
        return false;
    };
    pages.values().all(|entry| {
        entry
            .as_object()
            .is_some_and(|pairs| pairs.values().all(Value::is_string))
    })
}

/// Elixir's `inspect/1` over a JSON value: strings and scalars, lists with
/// `, ` and maps as `%{"key" => value}`.
fn inspect_value(value: &Value) -> String {
    match value {
        Value::Null => "nil".to_owned(),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(inspect_value)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(map) => format!(
            "%{{{}}}",
            map.iter()
                .map(|(key, value)| format!(
                    "{} => {}",
                    Value::String(key.clone()),
                    inspect_value(value)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        scalar => scalar.to_string(),
    }
}

/// Validates `merged` (the stored map with the delta applied) against
/// [`RULES`]; `stored` is the row as it was and `themes` the valid theme
/// choices (`Themes.all/0`). A JSON `null` is skipped, as Elixir skips `nil`.
/// The message is Elixir's `"invalid value for <key>: <inspect(value)>"`.
fn validate(
    merged: &Map<String, Value>,
    stored: &Map<String, Value>,
    themes: &[(String, String)],
) -> Result<(), AccountsError> {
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
            Rule::ThemeSlot(scheme) => !changed || valid_theme_slot(value, scheme, themes),
            Rule::HomeCountry => !changed || one_of(value, COUNTRIES),
            Rule::StreamingServices => !changed || valid_streaming_services(value),
            Rule::KeyList {
                allowed,
                changed_only,
            } => (!changed && *changed_only) || valid_key_list(value, allowed),
            Rule::LibraryListing => !changed || valid_library_listing(value),
            Rule::Timestamp => !changed || valid_timestamp(value),
        };
        if !ok {
            return Err(AccountsError::invalid(
                "preferences",
                format!("invalid value for {key}: {}", inspect_value(value)),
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

fn new_row(
    user_id: Uuid,
    now: mydia_db::types::UtcSeconds,
    preferences: Map<String, Value>,
) -> user_preferences::ActiveModel {
    user_preferences::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        user_id: Set(DbUuid(user_id)),
        preferences: Set(Some(JsonMap(Value::Object(preferences)))),
        inserted_at: Set(now),
        updated_at: Set(now),
    }
}

/// The preferences a new account starts with a copy of.
const INHERITED_KEYS: &[&str] = &["time_zone", "clock_format", "week_start"];

/// The [`INHERITED_KEYS`] of the oldest admin other than `user_id`. Empty for
/// the first account.
async fn admin_time_preferences<C: ConnectionTrait>(
    conn: &C,
    user_id: Uuid,
) -> Result<Map<String, Value>, DbErr> {
    let Some(admin) = users::Entity::find()
        .filter(users::Column::Role.eq(Role::Admin.as_str()))
        .filter(users::Column::Id.ne(DbUuid(user_id)))
        .order_by_asc(users::Column::InsertedAt)
        .order_by_asc(users::Column::Id)
        .one(conn)
        .await?
    else {
        return Ok(Map::new());
    };
    let row = user_preferences::Entity::find()
        .filter(user_preferences::Column::UserId.eq(admin.id))
        .one(conn)
        .await?;
    let mut stored = row.as_ref().map(stored_map).unwrap_or_default();
    stored.retain(|key, value| INHERITED_KEYS.contains(&key.as_str()) && !value.is_null());
    Ok(stored)
}

/// Marks a new account as not yet onboarded and starts it on the admin's time
/// zone, clock and first day of the week (Elixir starts every account on the
/// defaults). Call it in the transaction that inserts the user.
pub(crate) async fn insert_pending<C: ConnectionTrait>(
    conn: &C,
    user_id: Uuid,
    now: mydia_db::types::UtcSeconds,
) -> Result<(), DbErr> {
    let mut preferences = default_preferences();
    preferences.extend(admin_time_preferences(conn, user_id).await?);
    preferences.insert("onboarding".to_owned(), Value::from("pending"));
    user_preferences::Entity::insert(new_row(user_id, now, preferences))
        .exec_without_returning(conn)
        .await?;
    Ok(())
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
    user_preferences::Entity::insert(new_row(user_id, now, default_preferences()))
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
    /// `@defaults`. Validated like Elixir; `add_movie_library_path_id` /
    /// `add_series_library_path_id` and `add_quality_profile_id` values in the
    /// delta must name an existing row of the right library type (`""` means
    /// inherit).
    pub async fn update_preferences(
        &self,
        user_id: Uuid,
        delta: Map<String, Value>,
    ) -> Result<Map<String, Value>, AccountsError> {
        for (key, allowed_types) in LIBRARY_PATH_KEYS {
            let id = match delta.get(*key) {
                None | Some(Value::Null) => continue,
                Some(Value::String(s)) if s.is_empty() => continue,
                Some(value) => value,
            };
            let exists = match id.as_str().and_then(|s| Uuid::parse_str(s).ok()) {
                Some(uuid) => {
                    mydia_settings::library_path_exists_as_type(&self.db, uuid, allowed_types)
                        .await?
                }
                None => false,
            };
            if !exists {
                return Err(unknown_reference(key, id));
            }
        }
        if let Some(id) = delta
            .get("add_quality_profile_id")
            .filter(|value| !value.is_null())
            .filter(|value| value.as_str() != Some(""))
        {
            let exists = match id.as_str().and_then(|s| Uuid::parse_str(s).ok()) {
                Some(uuid) => {
                    mydia_quality::profiles::quality_profile_exists(&self.db, uuid).await?
                }
                None => false,
            };
            if !exists {
                return Err(unknown_reference("add_quality_profile_id", id));
            }
        }
        let now = self.now();
        self.txn(move |txn| {
            Box::pin(async move {
                let row = ensure_row(txn, user_id, now, true).await?;
                let stored = stored_map(&row);
                let mut merged = stored.clone();
                merged.extend(delta);
                let themes = crate::themes::theme_choices(txn).await?;
                if let Err(err) = validate(&merged, &stored, &themes) {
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

/// The message for an `add_*` reference that names no matching row.
fn unknown_reference(key: &str, id: &Value) -> AccountsError {
    let shown = id.as_str().map_or_else(|| id.to_string(), str::to_owned);
    AccountsError::invalid("preferences", format!("unknown {key}: {shown}"))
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

    fn builtin_themes() -> Vec<(String, String)> {
        [
            ("mydia-light", "light"),
            ("nord", "light"),
            ("mydia-dark", "dark"),
            ("dracula", "dark"),
        ]
        .into_iter()
        .map(|(id, scheme)| (id.to_owned(), scheme.to_owned()))
        .collect()
    }

    #[test]
    fn stale_values_are_checked_only_when_changed() {
        let stored = obj(json!({"time_zone": "Gone/Zone", "radius": "blobby"}));
        assert!(validate(&stored, &stored, &[]).is_ok());
        let merged = obj(json!({"time_zone": "Other/Gone", "radius": "blobby"}));
        assert!(validate(&merged, &stored, &[]).is_err());
    }

    #[test]
    fn enums_are_checked_on_every_write() {
        let stored = obj(json!({"theme": "neon"}));
        assert!(validate(&stored, &stored, &[]).is_err());
        assert!(validate(&obj(json!({"theme": null})), &Map::new(), &[]).is_ok());
        assert!(validate(&obj(json!({"clock_format": "24"})), &Map::new(), &[]).is_ok());
        assert!(validate(&obj(json!({"clock_format": 24})), &Map::new(), &[]).is_err());
    }

    #[test]
    fn requests_seen_at_is_a_timestamp() {
        let ok = obj(json!({"requests_seen_at": "2026-12-26T20:46:59.000Z"}));
        assert!(validate(&ok, &Map::new(), &[]).is_ok());
        for bad in [json!("yesterday"), json!(""), json!(1)] {
            let bad = obj(json!({"requests_seen_at": bad}));
            assert!(validate(&bad, &Map::new(), &[]).is_err());
        }
    }

    #[test]
    fn time_zone_parsing_matches_elixir() {
        assert!(valid_time_zone(&json!(" :Europe/Lisbon ")));
        assert!(valid_time_zone(&json!("UTC")));
        assert!(!valid_time_zone(&json!("")));
        assert!(!valid_time_zone(&json!(1)));
    }

    #[test]
    fn theme_slots_accept_only_their_scheme() {
        let themes = builtin_themes();
        let ok = obj(json!({"light_theme": "nord", "dark_theme": "dracula"}));
        assert!(validate(&ok, &Map::new(), &themes).is_ok());
        let wrong_slot = obj(json!({"light_theme": "dracula"}));
        assert!(validate(&wrong_slot, &Map::new(), &themes).is_err());
        let unknown = obj(json!({"dark_theme": "not-a-theme"}));
        assert!(validate(&unknown, &Map::new(), &themes).is_err());
        let custom = vec![("custom-harbor-dusk".to_owned(), "dark".to_owned())];
        assert!(
            validate(
                &obj(json!({"dark_theme": "custom-harbor-dusk"})),
                &Map::new(),
                &custom
            )
            .is_ok()
        );
        assert!(
            validate(
                &obj(json!({"light_theme": "custom-harbor-dusk"})),
                &Map::new(),
                &custom
            )
            .is_err()
        );
    }

    #[test]
    fn discover_country_and_services_follow_elixir() {
        assert!(
            validate(
                &obj(json!({"discover_home_country": "CA"})),
                &Map::new(),
                &[]
            )
            .is_ok()
        );
        assert!(
            validate(
                &obj(json!({"discover_home_country": "ca"})),
                &Map::new(),
                &[]
            )
            .is_err()
        );
        assert!(validate(&obj(json!({"discover_home_country": 42})), &Map::new(), &[]).is_err());
        let ok = obj(json!({
            "discover_streaming_services": [{"id": 8001, "name": "Maplestream"}]
        }));
        assert!(validate(&ok, &Map::new(), &[]).is_ok());
        assert!(
            validate(
                &obj(json!({"discover_streaming_services": []})),
                &Map::new(),
                &[]
            )
            .is_ok()
        );
        for bad in [
            json!([{"id": 0, "name": "Maplestream"}]),
            json!([{"id": "8001", "name": "Maplestream"}]),
            json!([{"id": 8001, "name": "   "}]),
            json!([{"id": 8001}]),
            json!([{"id": 8001, "name": "A"}, {"id": 8001, "name": "B"}]),
            json!("8001"),
        ] {
            assert!(
                validate(
                    &obj(json!({"discover_streaming_services": bad})),
                    &Map::new(),
                    &[]
                )
                .is_err(),
                "{bad} should be rejected"
            );
        }
        let stale = obj(json!({"discover_streaming_services": [{"id": 8001}]}));
        assert!(validate(&stale, &stale, &[]).is_ok());
    }

    #[test]
    fn widget_and_poster_key_lists_follow_elixir() {
        assert!(
            validate(
                &obj(json!({"home_widgets": ["library_stats"]})),
                &Map::new(),
                &[]
            )
            .is_ok()
        );
        assert!(validate(&obj(json!({"home_widgets": []})), &Map::new(), &[]).is_ok());
        for bad in [
            json!(["library_stats", "invalid_key"]),
            json!(["library_stats", "library_stats"]),
            json!("library_stats"),
            json!([123]),
        ] {
            assert!(validate(&obj(json!({"home_widgets": bad})), &Map::new(), &[]).is_err());
        }
        assert!(
            validate(
                &obj(json!({"poster_fields": ["year", "show_status"]})),
                &Map::new(),
                &[]
            )
            .is_ok()
        );
        assert!(
            validate(
                &obj(json!({"poster_fields": POSTER_FIELD_KEYS})),
                &Map::new(),
                &[]
            )
            .is_ok()
        );
        for bad in [
            json!(["year", "bogus"]),
            json!(["year", "year"]),
            json!("year"),
            json!([1]),
        ] {
            assert!(validate(&obj(json!({"poster_fields": bad})), &Map::new(), &[]).is_err());
        }
        // Elixir checks home_widgets on every write, poster_fields only when changed.
        let stale_widgets = obj(json!({"home_widgets": ["bogus"]}));
        assert!(validate(&stale_widgets, &stale_widgets, &[]).is_err());
        let stale_posters = obj(json!({"poster_fields": ["retired_field"]}));
        assert!(validate(&stale_posters, &stale_posters, &[]).is_ok());
    }

    #[test]
    fn library_listing_requires_string_pair_entries() {
        let ok = obj(json!({"library_listing": {"movies": {"sort": "added_desc"}}}));
        assert!(validate(&ok, &Map::new(), &[]).is_ok());
        assert!(validate(&obj(json!({"library_listing": {}})), &Map::new(), &[]).is_ok());
        for bad in [
            json!({"movies": "junk"}),
            json!({"movies": {"sort": 3}}),
            json!("junk"),
        ] {
            assert!(validate(&obj(json!({"library_listing": bad})), &Map::new(), &[]).is_err());
        }
        let stale = obj(json!({"library_listing": "junk"}));
        assert!(validate(&stale, &stale, &[]).is_ok());
    }

    #[test]
    fn inspect_matches_elixir_for_lists_and_maps() {
        assert_eq!(inspect_value(&json!("neon")), "\"neon\"");
        assert_eq!(inspect_value(&json!(42)), "42");
        assert_eq!(inspect_value(&json!(null)), "nil");
        assert_eq!(inspect_value(&json!(["a", "b"])), "[\"a\", \"b\"]");
        assert_eq!(
            inspect_value(&json!({"id": 8001, "name": "Maplestream"})),
            "%{\"id\" => 8001, \"name\" => \"Maplestream\"}"
        );
    }
}

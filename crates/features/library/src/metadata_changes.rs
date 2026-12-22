//! What a metadata write changed: `ItemWrites.extract_meaningful_changes/2`
//! for the activity feed, and whether a row needs writing at all (an Ecto
//! changeset without changes writes nothing, so `updated_at` stays).

use mydia_events::activity::{ActivityRecord, Severity};
use serde_json::{Map, Value, json};

use crate::entities::media_items;

/// The `media_item.updated` record of `ItemWrites.persist_and_audit_media_item/3`
/// for a write that turned `old` into `new`, or `None` when no audited field
/// changed.
pub(crate) fn updated_record(
    old: &media_items::Model,
    new: &media_items::Model,
    actor: (&str, &str),
    reason: &str,
) -> Option<ActivityRecord> {
    let changes = item_changes(old, new);
    if changes.is_empty() {
        return None;
    }
    Some(ActivityRecord {
        category: "media".into(),
        kind: "media_item.updated".into(),
        actor_type: Some(actor.0.to_owned()),
        actor_id: Some(actor.1.to_owned()),
        resource_type: Some("media_item".into()),
        resource_id: Some(new.id.0),
        severity: Severity::Info,
        metadata: json!({
            "title": new.title,
            "media_type": new.r#type,
            "reason": reason,
            "changes": changes,
        }),
    })
}

/// `ItemWrites.extract_meaningful_changes/2` between two versions of an item,
/// serialised as `Events.media_item_updated/5` stores it. Empty means the
/// write is not worth an activity record: a refresh that only moved a vote
/// count or a popularity score.
fn item_changes(old: &media_items::Model, new: &media_items::Model) -> Map<String, Value> {
    let mut changes = Map::new();
    let mut put = |field: &str, old: Value, new: Value| {
        if old != new {
            changes.insert(field.to_owned(), json!({"old": old, "new": new}));
        }
    };
    put("title", json!(old.title), json!(new.title));
    put(
        "original_title",
        json!(old.original_title),
        json!(new.original_title),
    );
    put("year", json!(old.year), json!(new.year));
    put("tmdb_id", json!(old.tmdb_id), json!(new.tmdb_id));
    put("tvdb_id", json!(old.tvdb_id), json!(new.tvdb_id));
    put("category", json!(old.category), json!(new.category));
    changes.extend(metadata_changes(
        old.metadata.as_deref(),
        new.metadata.as_deref(),
    ));
    changes
}

/// `ItemWrites.extract_metadata_changes/2`.
fn metadata_changes(old: Option<&str>, new: Option<&str>) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(new) = object(new) else {
        return out;
    };
    let Some(old) = object(old) else {
        out.insert("metadata".into(), json!({"old": null, "new": "added"}));
        return out;
    };
    let mut fields = Vec::new();
    let mut put = |label: &str, old: Value, new: Value| {
        fields.push(json!({"field": label, "old": old, "new": new}));
    };
    let get = |map: &Map<String, Value>, field: &str| map.get(field).cloned().unwrap_or_default();
    for (field, label) in [
        ("overview", "overview"),
        ("poster_path", "poster"),
        ("backdrop_path", "backdrop"),
        ("tagline", "tagline"),
        ("vote_average", "rating"),
        ("runtime", "runtime"),
        ("genres", "genres"),
    ] {
        let (a, b) = (get(&old, field), get(&new, field));
        match field {
            // Shown to one decimal, so it only counts as changed at that
            // precision.
            "vote_average" => {
                let (a, b) = (rating(&a), rating(&b));
                if a != b {
                    put(label, a, b);
                }
            }
            _ if blank(&a) && blank(&b) || same_value(&a, &b) => {}
            "runtime" => put(label, minutes(a), minutes(b)),
            "genres" => put(label, count_or_null(&a), count_or_null(&b)),
            _ => put(label, present(&a), present(&b)),
        }
    }
    for field in ["cast", "crew"] {
        let count =
            |map: &Map<String, Value>| map.get(field).and_then(Value::as_array).map_or(0, Vec::len);
        let (a, b) = (count(&old), count(&new));
        if a != b {
            put(field, json!(a), json!(b));
        }
    }
    if !fields.is_empty() {
        out.insert("metadata_fields".into(), Value::Array(fields));
    }
    out
}

fn object(raw: Option<&str>) -> Option<Map<String, Value>> {
    match serde_json::from_str(raw?) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

/// Nothing to show: null, an empty text or an empty list.
fn blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

fn present(value: &Value) -> Value {
    if blank(value) {
        Value::Null
    } else {
        json!(true)
    }
}

fn count_or_null(value: &Value) -> Value {
    match value.as_array() {
        Some(list) if !list.is_empty() => json!(list.len()),
        _ => Value::Null,
    }
}

fn minutes(value: Value) -> Value {
    match value.as_i64() {
        Some(minutes) => json!(format!("{minutes}m")),
        None => value,
    }
}

fn rating(value: &Value) -> Value {
    match value.as_f64() {
        Some(rating) => json!((rating * 10.0).round() / 10.0),
        None => value.clone(),
    }
}

/// Whether two stored metadata documents say the same thing: key order,
/// `7` against `7.0` and an absent key against null do not count.
pub(crate) fn same_metadata(old: Option<&str>, new: Option<&str>) -> bool {
    old == new
        || match (object(old), object(new)) {
            (Some(old), Some(new)) => same_map(&old, &new, &[]),
            _ => false,
        }
}

/// [`same_metadata`] for an episode. `EpisodeDataType` does not read back the
/// ids that have their own columns, so a document stored without them is not
/// out of date.
pub(crate) fn same_episode_metadata(old: Option<&str>, new: Option<&str>) -> bool {
    old == new
        || match (object(old), object(new)) {
            (Some(old), Some(new)) => {
                same_map(&old, &new, &["provider_episode_id", "absolute_number"])
            }
            _ => false,
        }
}

fn same_map(a: &Map<String, Value>, b: &Map<String, Value>, ignored: &[&str]) -> bool {
    let within = |a: &Map<String, Value>, b: &Map<String, Value>| {
        a.iter()
            .filter(|(key, _)| !ignored.contains(&key.as_str()))
            .all(|(key, value)| same_value(value, b.get(key).unwrap_or(&Value::Null)))
    };
    within(a, b) && within(b, a)
}

fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => same_map(a, b, &[]),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_value(a, b))
        }
        (Value::Number(a), Value::Number(b)) => a == b || a.as_f64() == b.as_f64(),
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(old: &Value, new: &Value) -> Value {
        Value::Object(metadata_changes(
            Some(&old.to_string()),
            Some(&new.to_string()),
        ))
    }

    #[test]
    fn drifting_votes_and_popularity_are_not_changes() {
        let old = json!({"vote_average": 7.81, "vote_count": 10, "popularity": 1.5});
        let new = json!({"vote_average": 7.84, "vote_count": 12, "popularity": 2.5});
        assert_eq!(changes(&old, &new), json!({}));
    }

    #[test]
    fn visible_fields_are_reported_as_the_feed_shows_them() {
        let old = json!({"overview": "a", "poster_path": "/1", "tagline": "", "vote_average": 7.1,
            "runtime": 90, "genres": ["Drama"], "cast": [1, 2], "crew": []});
        let new = json!({"overview": "b", "poster_path": null, "tagline": null, "vote_average": 7.2,
            "runtime": 95, "genres": ["Drama", "Crime"], "cast": [1], "crew": []});
        assert_eq!(
            changes(&old, &new),
            json!({"metadata_fields": [
                {"field": "overview", "old": true, "new": true},
                {"field": "poster", "old": true, "new": null},
                {"field": "rating", "old": 7.1, "new": 7.2},
                {"field": "runtime", "old": "90m", "new": "95m"},
                {"field": "genres", "old": 1, "new": 2},
                {"field": "cast", "old": 2, "new": 1},
            ]})
        );
        assert_eq!(
            Value::Object(metadata_changes(None, Some("{}"))),
            json!({"metadata": {"old": null, "new": "added"}})
        );
    }

    #[test]
    fn stored_documents_compare_by_meaning() {
        let same = |a, b| same_metadata(Some(a), Some(b));
        assert!(same(r#"{"a":1,"b":[7]}"#, r#"{"b":[7.0],"a":1,"c":null}"#));
        assert!(!same(r#"{"a":1}"#, r#"{"a":2}"#));
        assert!(!same_metadata(None, Some("{}")));
        let (old, new) = (
            r#"{"name":"x"}"#,
            r#"{"name":"x","provider_episode_id":"9"}"#,
        );
        assert!(same_episode_metadata(Some(old), Some(new)));
        assert!(!same(old, new));
    }
}

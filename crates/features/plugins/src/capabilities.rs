//! Capability set comparison (`Mydia.Plugins.Capabilities`).

use std::collections::BTreeMap;

use serde_json::{Map, Value};

/// A capability set: `class => payload`.
pub type Capabilities = Map<String, Value>;

/// The subset of `requested` that `granted` does not cover, as
/// `class => [uncovered values]` (`ungranted/2`).
pub fn ungranted(requested: &Capabilities, granted: &Capabilities) -> Capabilities {
    let mut out = Map::new();
    for (class, payload) in requested {
        match granted.get(class) {
            None => {
                out.insert(class.clone(), Value::Array(normalize(payload)));
            }
            Some(granted_payload) => {
                let requested_values = normalize(payload);
                let granted_values = normalize(granted_payload);
                let extra: Vec<Value> = requested_values
                    .into_iter()
                    .filter(|v| !granted_values.contains(v))
                    .collect();
                if !extra.is_empty() {
                    out.insert(class.clone(), Value::Array(extra));
                }
            }
        }
    }
    out
}

/// True when `granted` covers every class and value in `requested`.
pub fn covered(requested: &Capabilities, granted: &Capabilities) -> bool {
    ungranted(requested, granted).is_empty()
}

/// Normalize a payload: `nil` -> `[]`, list -> items, anything else -> one
/// opaque value compared by equality.
fn normalize(payload: &Value) -> Vec<Value> {
    match payload {
        Value::Null => Vec::new(),
        Value::Array(items) => items.clone(),
        other => vec![other.clone()],
    }
}

/// Compact, log-friendly string (`summary/1`).
pub fn summary(set: &Capabilities) -> String {
    if set.is_empty() {
        return "(none)".to_owned();
    }
    let mut entries: Vec<(&String, &Value)> = set.iter().collect();
    entries.sort_by_key(|(class, _)| *class);
    entries
        .into_iter()
        .map(|(class, payload)| {
            let values = normalize(payload);
            if values.is_empty() {
                class.clone()
            } else {
                let rendered: Vec<String> = values
                    .iter()
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .collect();
                format!("{class} [{}]", rendered.join(", "))
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Compare two capability JSON maps ignoring order of values lists.
pub fn equal(a: &BTreeMap<String, Vec<String>>, b: &BTreeMap<String, Vec<String>>) -> bool {
    a == b
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;
    use serde_json::json;

    fn caps(v: Value) -> Capabilities {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn unchanged_set_is_covered() {
        let set = caps(json!({"net:http": ["a.test"], "state:kv": []}));
        assert!(covered(&set, &set));
    }

    #[test]
    fn new_class_and_widened_payload_are_reported() {
        let requested = caps(json!({
            "events:subscribe": ["media_item.added", "download.completed"],
            "net:http": ["a.test", "b.test"],
            "state:kv": []
        }));
        let granted = caps(json!({
            "events:subscribe": ["media_item.added"],
            "net:http": ["a.test"]
        }));
        let missing = ungranted(&requested, &granted);
        assert_eq!(missing["events:subscribe"], json!(["download.completed"]));
        assert_eq!(missing["net:http"], json!(["b.test"]));
        assert_eq!(missing["state:kv"], json!([]));
    }

    #[test]
    fn narrowed_payload_and_operator_widened_grant_are_not_reported() {
        let requested =
            caps(json!({"net:http": ["a.test"], "events:subscribe": ["media_item.added"]}));
        let granted = caps(
            json!({"net:http": ["a.test", "b.test"], "events:subscribe": ["media_item.added", "download.completed"]}),
        );
        assert!(covered(&requested, &granted));
    }

    #[test]
    fn opaque_payload_change_is_reported() {
        let requested = caps(json!({"data:read": {"x": 1}}));
        let granted = caps(json!({"data:read": {"x": 2}}));
        assert!(!covered(&requested, &granted));
    }

    #[test]
    fn summary_is_compact_and_sorted() {
        let set = caps(json!({
            "net:http": ["api.example.com"],
            "state:kv": [],
            "events:subscribe": ["media_item.added"]
        }));
        assert_eq!(
            summary(&set),
            "events:subscribe [media_item.added], net:http [api.example.com], state:kv"
        );
        assert_eq!(summary(&Map::new()), "(none)");
    }
}

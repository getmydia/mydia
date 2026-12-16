//! Per-instance choice of subscribed events (`Mydia.Plugins.EventSelection`).

use serde_json::{Map, Value};

use crate::manifest::EventField;
use crate::plugin::Plugin;

/// The events an instance with `settings` receives, in `plugin.events` order.
pub fn selected(plugin: &Plugin, settings: Option<&Map<String, Value>>) -> Vec<String> {
    let Some(field) = &plugin.event_selection else {
        return plugin.events.clone();
    };
    let chosen = match settings.and_then(|s| s.get(&field.key)) {
        Some(value) if !value.is_null() => Some(parse_value(value)),
        _ => field.default.clone(),
    };
    match chosen {
        None => plugin.events.clone(),
        Some(list) => plugin
            .events
            .iter()
            .filter(|event| list.contains(event))
            .cloned()
            .collect(),
    }
}

pub fn wants(plugin: &Plugin, settings: Option<&Map<String, Value>>, event_type: &str) -> bool {
    selected(plugin, settings).iter().any(|e| e == event_type)
}

/// Seed the events field with the full subscribed list when the settings do
/// not carry it yet (`seed/2`).
pub fn seed(manifest_map: &Value, mut settings: Map<String, Value>) -> Map<String, Value> {
    let schema = manifest_map
        .get("settings_schema")
        .and_then(Value::as_array)
        .map(|items| items.as_slice())
        .unwrap_or(&[]);
    if let Some(field) = crate::manifest::event_field(schema)
        && !settings.contains_key(&field.key)
    {
        let events = manifest_map
            .get("capabilities")
            .and_then(|c| c.get("events:subscribe"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        settings.insert(field.key, Value::Array(events));
    }
    settings
}

fn parse_value(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        Value::String(text) => text
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// Convenience for tests/descriptor construction.
pub fn event_field_of(field: Option<EventField>) -> Option<EventField> {
    field
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;
    use crate::manifest::Manifest;
    use crate::plugin::Plugin;
    use serde_json::json;

    fn plugin() -> Plugin {
        let manifest = Manifest::parse(&json!({
            "slug": "p", "name": "P", "version": "1.0.0",
            "capabilities": {"events:subscribe": ["media_item.added", "download.completed"]},
            "settings_schema": [
                {"key": "events", "type": "events", "default": ["media_item.added"]}
            ]
        }))
        .unwrap();
        Plugin::from_manifest(&manifest, Default::default())
    }

    #[test]
    fn absent_key_uses_default_and_missing_default_means_all() {
        let p = plugin();
        assert_eq!(selected(&p, None), vec!["media_item.added"]);
        let map = Map::from_iter([("events".into(), json!(["download.completed"]))]);
        assert_eq!(selected(&p, Some(&map)), vec!["download.completed"]);
        let map = Map::from_iter([(
            "events".into(),
            json!("download.completed, media_item.added"),
        )]);
        assert_eq!(
            selected(&p, Some(&map)),
            vec!["media_item.added", "download.completed"]
        );
        let map = Map::from_iter([("events".into(), json!([]))]);
        assert!(selected(&p, Some(&map)).is_empty());
    }

    #[test]
    fn seed_only_adds_when_absent() {
        let manifest = json!({
            "settings_schema": [{"key": "events", "type": "events"}],
            "capabilities": {"events:subscribe": ["media_item.added", "download.completed"]}
        });
        let seeded = seed(&manifest, Map::new());
        assert_eq!(
            seeded["events"],
            json!(["media_item.added", "download.completed"])
        );
        let existing = Map::from_iter([("events".into(), json!([]))]);
        let kept = seed(&manifest, existing.clone());
        assert_eq!(kept, existing);
    }
}

//! Whether an installed plugin still lacks something it cannot work without.
//!
//! Decided here because the browser never sees secret settings.

use serde_json::{Map, Value};

/// Whether an approved, enabled plugin with these stored `settings` and
/// `instance_count` servers cannot work yet.
///
/// A plugin that works per server needs one, but only a setup wizard can add
/// it, so without a wizard there is nothing to ask for.
pub fn needs_setup(manifest: &Value, settings: &Map<String, Value>, instance_count: usize) -> bool {
    let flag = |key: &str| manifest.get(key).and_then(Value::as_bool) == Some(true);
    if flag("multi_instance") {
        return flag("setup") && instance_count == 0;
    }
    manifest
        .get("settings_schema")
        .and_then(Value::as_array)
        .is_some_and(|fields| {
            fields.iter().any(|field| {
                field.get("required").and_then(Value::as_bool) == Some(true)
                    && visible(field, settings)
                    && field
                        .get("key")
                        .and_then(Value::as_str)
                        .is_some_and(|key| is_empty(settings.get(key)))
            })
        })
}

fn is_empty(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => text.trim().is_empty(),
        Some(Value::Array(items)) => items.is_empty(),
        Some(_) => false,
    }
}

/// A value as the settings form compares it, with JavaScript's `String()`: a
/// list is its items with commas between them.
fn form_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(form_text).collect::<Vec<_>>().join(","),
        other => other.to_string(),
    }
}

/// `visible_when`, as the settings form reads it: an unset value is `""`.
fn visible(field: &Value, settings: &Map<String, Value>) -> bool {
    let Some(conditions) = field.get("visible_when").and_then(Value::as_object) else {
        return true;
    };
    conditions.iter().all(|(key, allowed)| {
        let current = settings.get(key).map(form_text).unwrap_or_default();
        match allowed {
            Value::Array(options) => options.iter().any(|o| o.as_str() == Some(&current)),
            other => other.as_str() == Some(&current),
        }
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;
    use serde_json::json;

    fn check(manifest: &Value, settings: Value, instances: usize) -> bool {
        needs_setup(manifest, settings.as_object().unwrap(), instances)
    }

    #[test]
    fn required_setting() {
        for kind in ["url", "secret"] {
            let manifest = json!({"settings_schema": [
                {"key": "it", "type": kind, "required": true},
                {"key": "other", "type": "string"},
            ]});
            for empty in [
                json!({}),
                json!({"it": null}),
                json!({"it": ""}),
                json!({"it": "  "}),
            ] {
                assert!(check(&manifest, empty, 0));
            }
            assert!(!check(&manifest, json!({"it": "x"}), 0));
        }
    }

    #[test]
    fn hidden_setting_does_not_count() {
        let manifest = json!({"settings_schema": [
            {"key": "provider", "type": "enum", "options": ["Ollama", "OpenAI"]},
            {"key": "url", "type": "url", "required": true,
             "visible_when": {"provider": ["", "Ollama"]}},
        ]});
        assert!(check(&manifest, json!({}), 0));
        assert!(check(&manifest, json!({"provider": "Ollama"}), 0));
        assert!(!check(&manifest, json!({"provider": "OpenAI"}), 0));
    }

    /// The form compares a list as JavaScript's `String()` writes it.
    #[test]
    fn setting_that_depends_on_events() {
        let manifest = json!({"settings_schema": [
            {"key": "events", "type": "events"},
            {"key": "url", "type": "url", "required": true,
             "visible_when": {"events": "download.completed"}},
        ]});
        assert!(check(
            &manifest,
            json!({"events": ["download.completed"]}),
            0
        ));
        let two = json!({"events": ["media_item.added", "download.completed"]});
        assert!(!check(&manifest, two, 0));
    }

    #[test]
    fn per_server_plugin() {
        let wizard = json!({"multi_instance": true, "setup": true});
        assert!(check(&wizard, json!({}), 0));
        assert!(!check(&wizard, json!({}), 1));
        // Its required settings belong to each server.
        let schema = json!([{"key": "url", "type": "url", "required": true}]);
        let no_wizard = json!({"multi_instance": true, "settings_schema": schema});
        assert!(!check(&no_wizard, json!({}), 0));
    }

    #[test]
    fn bundled_manifests() {
        let read = |json: &str| serde_json::from_str::<Value>(json).unwrap();
        let webhook = read(include_str!("../bundled/webhook_notifier.json"));
        assert!(check(&webhook, json!({}), 0));
        // It posts to Discord when no target was ever chosen.
        let saved = json!({"webhook_url": "https://discord.com/api/webhooks/1", "target": ""});
        assert!(!check(&webhook, saved, 0));
        let simkl = read(include_str!("../bundled/simkl_sync.json"));
        assert!(!check(&simkl, json!({}), 0));
        let plex = read(include_str!("../bundled/plex.json"));
        assert!(check(&plex, json!({}), 0));
        assert!(!check(&plex, json!({}), 1));
    }
}

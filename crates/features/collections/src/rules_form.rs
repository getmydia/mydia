//! The rules editor's form, turned into stored rules JSON exactly as
//! Elixir's `MydiaWeb.CollectionLive.SmartRulesParams.build_json/1` does:
//! the SPA sends what the user typed (strings, or lists for multi-value
//! operators) and the server parses values like the `LiveView` form.

use serde::Deserialize;
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

/// A condition value as typed: one string, or several for `in`, `not_in`
/// and `contains_any`.
#[derive(Debug, Clone, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(untagged)]
pub enum FormValue {
    One(String),
    Many(Vec<String>),
}

/// One condition row of the editor.
#[derive(Debug, Clone, Deserialize, ToSchema, PartialEq, Eq)]
pub struct FormCondition {
    pub field: String,
    pub operator: String,
    pub value: Option<FormValue>,
}

/// The rules editor's fields (the `LiveView` form's params).
#[derive(Debug, Clone, Deserialize, ToSchema, PartialEq, Eq, Default)]
pub struct RulesForm {
    /// `all` (default) or `any`.
    pub match_type: Option<String>,
    #[serde(default)]
    pub conditions: Vec<FormCondition>,
    /// Empty for none.
    pub sort_field: Option<String>,
    /// Default `desc`.
    pub sort_direction: Option<String>,
    /// Digits, or empty for none.
    pub limit: Option<String>,
}

const STRING_FIELDS: &[&str] = &[
    "category",
    "type",
    "title",
    "metadata.original_language",
    "metadata.status",
];
const NUMERIC_FIELDS: &[&str] = &["year", "metadata.vote_average"];

/// Why a form cannot be encoded (Elixir raises on these: a non-numeric
/// `limit`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("limit must be a whole number")]
pub struct FormError;

/// `Integer.parse/1` that must consume the whole string.
fn whole_integer(s: &str) -> Option<i64> {
    s.parse().ok()
}

/// `parse_number/1`: an integer, else the string.
fn parse_number(s: &str) -> Value {
    whole_integer(s).map_or_else(|| Value::String(s.to_owned()), Value::from)
}

/// `value_list/1`.
fn value_list(v: Option<&FormValue>) -> Vec<String> {
    let raw: Vec<String> = match v {
        None => Vec::new(),
        Some(FormValue::Many(items)) => items.clone(),
        Some(FormValue::One(s)) => s.split(',').map(str::to_owned).collect(),
    };
    raw.iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

fn parse_value(field: &str, value: Option<&FormValue>, operator: &str) -> Value {
    if ["in", "not_in", "contains_any"].contains(&operator) {
        return json!(value_list(value));
    }
    let text = match value {
        // A list outliving a switch to a scalar operator: its first entry.
        Some(FormValue::Many(_)) => value_list(value).into_iter().next().unwrap_or_default(),
        Some(FormValue::One(s)) => s.clone(),
        // Elixir would crash on a missing value; treat it as empty.
        None => String::new(),
    };
    if operator == "between" {
        let parts: Vec<&str> = text.split(',').collect();
        return match parts.as_slice() {
            [min, max] => json!([parse_number(min.trim()), parse_number(max.trim())]),
            _ => Value::String(text),
        };
    }
    if STRING_FIELDS.contains(&field) {
        return Value::String(text);
    }
    if NUMERIC_FIELDS.contains(&field) {
        return parse_number(&text);
    }
    if field == "monitored" {
        return match text.trim().to_lowercase().as_str() {
            "true" | "1" => Value::Bool(true),
            "false" | "0" => Value::Bool(false),
            _ => Value::String(text),
        };
    }
    parse_number(&text)
}

impl RulesForm {
    /// `build_json/1` as a value (keys sorted, as Jason encodes Elixir maps).
    pub fn to_value(&self) -> Result<Value, FormError> {
        let mut rules = Map::new();
        rules.insert(
            "match_type".to_owned(),
            json!(self.match_type.clone().unwrap_or_else(|| "all".to_owned())),
        );
        let conditions: Vec<Value> = self
            .conditions
            .iter()
            .filter(|c| !c.field.is_empty())
            .map(|c| {
                json!({
                    "field": c.field,
                    "operator": c.operator,
                    "value": parse_value(&c.field, c.value.as_ref(), &c.operator),
                })
            })
            .collect();
        rules.insert("conditions".to_owned(), Value::Array(conditions));
        let sort_field = self.sort_field.clone().unwrap_or_default();
        if !sort_field.is_empty() {
            let direction = self
                .sort_direction
                .clone()
                .unwrap_or_else(|| "desc".to_owned());
            rules.insert(
                "sort".to_owned(),
                json!({"field": sort_field, "direction": direction}),
            );
        }
        match self.limit.as_deref() {
            None | Some("") => {}
            Some(s) => {
                let limit = whole_integer(s).ok_or(FormError)?;
                if limit > 0 {
                    rules.insert("limit".to_owned(), Value::from(limit));
                }
            }
        }
        Ok(Value::Object(rules))
    }

    /// `build_json/1`: the stored text.
    pub fn to_json(&self) -> Result<String, FormError> {
        Ok(self.to_value()?.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_values_like_the_liveview_form() {
        let form = RulesForm {
            match_type: None,
            conditions: vec![
                FormCondition {
                    field: "year".into(),
                    operator: "between".into(),
                    value: Some(FormValue::One("1990, 1999".into())),
                },
                FormCondition {
                    field: "metadata.vote_average".into(),
                    operator: "gte".into(),
                    value: Some(FormValue::One("7.5".into())),
                },
                FormCondition {
                    field: "monitored".into(),
                    operator: "eq".into(),
                    value: Some(FormValue::One(" TRUE ".into())),
                },
                FormCondition {
                    field: "metadata.genres".into(),
                    operator: "contains_any".into(),
                    value: Some(FormValue::One("Action, ,Drama".into())),
                },
                FormCondition {
                    field: String::new(),
                    operator: "eq".into(),
                    value: None,
                },
            ],
            sort_field: Some("year".into()),
            sort_direction: None,
            limit: Some("10".into()),
        };
        assert_eq!(
            form.to_value().unwrap(),
            json!({
                "match_type": "all",
                "conditions": [
                    {"field": "year", "operator": "between", "value": [1990, 1999]},
                    {"field": "metadata.vote_average", "operator": "gte", "value": "7.5"},
                    {"field": "monitored", "operator": "eq", "value": true},
                    {"field": "metadata.genres", "operator": "contains_any", "value": ["Action", "Drama"]},
                ],
                "sort": {"field": "year", "direction": "desc"},
                "limit": 10,
            })
        );
    }
}

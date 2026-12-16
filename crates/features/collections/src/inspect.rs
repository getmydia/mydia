//! Elixir's `inspect/1` and `to_string/1` (string interpolation) over
//! decoded JSON, so validation messages read exactly like Elixir's.

use serde_json::Value;

/// Elixir's float formatting: shortest round-trip digits, always with a
/// fraction (`7.0`, `0.1`, `1.5e20`).
fn float(f: f64) -> String {
    let s = format!("{f:?}");
    match s.split_once('e') {
        Some((mantissa, exp)) if !mantissa.contains('.') => format!("{mantissa}.0e{exp}"),
        _ => s,
    }
}

fn number(n: &serde_json::Number) -> String {
    if n.is_f64() {
        n.as_f64().map_or_else(|| n.to_string(), float)
    } else {
        n.to_string()
    }
}

/// `inspect/1`.
pub fn inspect(v: &Value) -> String {
    match v {
        Value::Null => "nil".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => number(n),
        Value::String(s) => {
            let mut out = String::from("\"");
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\t' => out.push_str("\\t"),
                    '\r' => out.push_str("\\r"),
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        }
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(inspect).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(map) => {
            if map.is_empty() {
                return "%{}".to_owned();
            }
            format!(
                "%{{{}}}",
                map.iter()
                    .map(|(k, v)| format!(
                        "{} => {}",
                        inspect(&Value::String(k.clone())),
                        inspect(v)
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    }
}

/// `to_string/1` (`String.Chars`): strings as they are, `nil` empty, lists
/// as chardata (integers are codepoints). Maps have no `String.Chars` in
/// Elixir (it raises); they render as `inspect/1` here.
pub fn to_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => number(n),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Number(n) if !n.is_f64() => n
                    .as_u64()
                    .and_then(|c| u32::try_from(c).ok())
                    .and_then(char::from_u32)
                    .map_or_else(|| number(n), String::from),
                other => to_string(other),
            })
            .collect(),
        Value::Object(_) => inspect(v),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn inspects_like_elixir() {
        assert_eq!(inspect(&json!("abc")), "\"abc\"");
        assert_eq!(inspect(&json!(7.0)), "7.0");
        assert_eq!(inspect(&json!(7)), "7");
        assert_eq!(inspect(&json!(null)), "nil");
        assert_eq!(inspect(&json!([1, "a"])), "[1, \"a\"]");
        assert_eq!(inspect(&json!({"a": 1})), "%{\"a\" => 1}");
        assert_eq!(to_string(&json!(2.5)), "2.5");
        assert_eq!(to_string(&json!(["Ac", "tion"])), "Action");
    }
}

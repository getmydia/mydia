//! `Jason.encode!/1` of a decoded JSON term, as the Elixir relay writes one
//! back out (`ErrorTracker`'s context column, for one).
//!
//! An object's keys come out sorted by their bytes (an Elixir map of up to 32
//! keys iterates in term order), floats as `:io_lib_format.fwrite_g/1` writes
//! them (`1.0e20`, `100.0`), strings with Jason's escapes.
//!
//! Deviations: a map of more than 32 keys has no stable order in Elixir; its
//! keys are sorted here too. An integer outside the 64-bit range was already
//! read as a float by `serde_json`, so it comes out as one.

use serde_json::Value;

use crate::inspect::float_to_string;
use crate::pairing::json_string;

/// `Jason.encode!(value)`.
pub fn encode(value: &Value) -> String {
    let mut out = String::new();
    write(&mut out, value);
    out
}

/// Appends `Jason.encode!(value)` to `out`.
pub fn write(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&number(n)),
        Value::String(s) => out.push_str(&json_string(s)),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(out, item);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
            out.push('{');
            for (i, (key, item)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&json_string(key));
                out.push(':');
                write(out, item);
            }
            out.push('}');
        }
    }
}

/// An integer as written; a float as `Float.to_string/1`.
pub fn number(n: &serde_json::Number) -> String {
    match n.as_f64() {
        Some(f) if n.is_f64() => float_to_string(f),
        _ => n.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::encode;

    #[test]
    fn matches_jason() {
        // Jason.encode!/1 at the pin, of the same decoded terms.
        assert_eq!(
            encode(&json!({"f": 1.0e20, "g": 100.0, "h": 1e-7, "b": [1, "x\n\u{1}"], "a": null})),
            r#"{"a":null,"b":[1,"x\n\u0001"],"f":1.0e20,"g":100.0,"h":1.0e-7}"#
        );
        assert_eq!(
            encode(&json!({"é": 1, "z": 2, "Z": true})),
            r#"{"Z":true,"z":2,"é":1}"#
        );
    }
}

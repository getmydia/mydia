//! Elixir's `inspect/1` of the terms the relay puts in an error message: JSON
//! values (maps with string keys, lists, strings, numbers, booleans, `nil`)
//! inside tuples. Output is on one line (`inspect/1` has no line width), and
//! `:limit` is 50, a budget a container passes on to what it holds: a
//! container with budget `n` shows `n` elements and then `...`, and the
//! element at position `i` is inspected with budget `n - i`.
//!
//! Deviations: a map of more than 32 keys has no stable order in Elixir; its
//! keys are sorted here. A string with a character `String.printable?/1`
//! refuses is written as a `<<...>>` binary; of the printable ones only the
//! few Unicode format and separator characters listed in [`escaped`] are
//! written as `\uXXXX`, as Elixir does for non-printable code points.

use std::fmt::Write;

use serde_json::Value;

pub const LIMIT: usize = 50;
const PRINTABLE_LIMIT: usize = 4096;

/// `inspect(value)`.
pub fn value(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value, LIMIT);
    out
}

/// `inspect(value, limit: limit)`.
pub fn value_with_limit(value: &Value, limit: usize) -> String {
    let mut out = String::new();
    write_value(&mut out, value, limit);
    out
}

/// `inspect({:http_error, status, body})` with `limit` as the tuple's budget
/// (`LIMIT` at the top; a tuple nested as the second element of another gets
/// `LIMIT - 2`): its three elements spend three before the body gets its share.
pub fn http_error(status: u16, body: &Value, limit: usize) -> String {
    let mut out = format!("{{:http_error, {status}, ");
    write_value(&mut out, body, limit.saturating_sub(3));
    out.push('}');
    out
}

fn write_value(out: &mut String, value: &Value, limit: usize) {
    match value {
        Value::Null => out.push_str("nil"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => write_number(out, n),
        Value::String(s) => write_string(out, s),
        Value::Array(items) => {
            container(out, "[", "]", limit, items.iter(), |out, item, budget| {
                write_value(out, item, budget);
            });
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
            container(
                out,
                "%{",
                "}",
                limit,
                entries.into_iter(),
                |out, (key, item), budget| {
                    write_string(out, key);
                    out.push_str(" => ");
                    write_value(out, item, budget);
                },
            );
        }
    }
}

/// `Inspect.Algebra.container_doc/6`: elements until the budget is spent.
fn container<T>(
    out: &mut String,
    open: &str,
    close: &str,
    limit: usize,
    items: impl Iterator<Item = T>,
    mut each: impl FnMut(&mut String, T, usize),
) {
    out.push_str(open);
    let mut budget = limit;
    for (i, item) in items.enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        if budget == 0 {
            out.push_str("...");
            break;
        }
        budget -= 1;
        each(out, item, budget);
    }
    out.push_str(close);
}

fn write_number(out: &mut String, n: &serde_json::Number) {
    if let Some(i) = n.as_i64() {
        let _ = write!(out, "{i}");
    } else if let Some(u) = n.as_u64() {
        let _ = write!(out, "{u}");
    } else if let Some(f) = n.as_f64() {
        out.push_str(&float(f));
    }
}

/// `inspect/1` of a float: the shortest digits that read back. At or above 1.0
/// it is plain up to 15 digits before the point (`1.0e16` after); below 1.0
/// plain unless scientific is strictly shorter (`0.0001`, `1.2e-4`, `1.0e-5`).
fn float(f: f64) -> String {
    format_float(f, false)
}

/// `Float.to_string/1` (`String.Chars`, and Jason's `:io_lib_format.fwrite_g/1`):
/// the shortest digits that read back, plain unless scientific is strictly
/// shorter, at any magnitude (`100.0`, `1.0e3`, `99999.0`, `1.0e5`, `1.0e15`).
pub(crate) fn float_to_string(f: f64) -> String {
    format_float(f, true)
}

fn format_float(f: f64, shortest: bool) -> String {
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0" } else { "0.0" }.to_owned();
    }
    let sci = format!("{f:e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let sign = if negative { "-" } else { "" };
    let plain = if exp >= 0 {
        let int_len = usize::try_from(exp).unwrap_or(0) + 1;
        let (int_part, frac) = if digits.len() > int_len {
            (digits[..int_len].to_owned(), digits[int_len..].to_owned())
        } else {
            (
                format!("{digits}{}", "0".repeat(int_len - digits.len())),
                "0".to_owned(),
            )
        };
        format!("{sign}{int_part}.{frac}")
    } else {
        let zeros = usize::try_from(exp.unsigned_abs()).unwrap_or(1) - 1;
        format!("{sign}0.{}{digits}", "0".repeat(zeros))
    };
    let frac = if digits.len() > 1 { &digits[1..] } else { "0" };
    let scientific = format!("{sign}{}.{frac}e{exp}", &digits[..1]);
    let plain_wins = if exp >= 0 && !shortest {
        exp < 16
    } else {
        plain.len() <= scientific.len()
    };
    if plain_wins { plain } else { scientific }
}

/// Code points Elixir writes as `\uXXXX` inside a printable string.
fn escaped(c: char) -> bool {
    matches!(
        u32::from(c),
        0xA0 | 0xAD
            | 0x600..=0x605
            | 0x1680
            | 0x180E
            | 0x2000..=0x200F
            | 0x2028..=0x202F
            | 0x205F..=0x2064
            | 0x2066..=0x206F
            | 0x3000
            | 0xFEFF
    )
}

fn printable(s: &str) -> bool {
    s.chars().all(|c| match c {
        '\n' | '\r' | '\t' | '\u{b}' | '\u{8}' | '\u{c}' | '\u{1b}' | '\u{7f}' | '\u{7}' => true,
        c => !c.is_control(),
    })
}

fn write_string(out: &mut String, s: &str) {
    if !printable(s) {
        out.push_str("<<");
        for (i, b) in s.bytes().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "{b}");
        }
        out.push_str(">>");
        return;
    }
    out.push('"');
    let mut chars = s.chars().peekable();
    let mut shown = 0usize;
    let mut cut = false;
    while let Some(c) = chars.next() {
        if shown == PRINTABLE_LIMIT {
            cut = true;
            break;
        }
        shown += 1;
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{b}' => out.push_str("\\v"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\u{1b}' => out.push_str("\\e"),
            '\u{7f}' => out.push_str("\\d"),
            '\u{7}' => out.push_str("\\a"),
            '#' if chars.peek() == Some(&'{') => out.push_str("\\#"),
            c if escaped(c) => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    if cut {
        out.push_str(" <> ...");
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn matches_elixirs_inspect() {
        assert_eq!(
            http_error(
                401,
                &json!({"error": "Invalid API key", "Message": "x"}),
                LIMIT
            ),
            r#"{:http_error, 401, %{"Message" => "x", "error" => "Invalid API key"}}"#
        );
        assert_eq!(
            value(&json!(["a", 1, 2.0, {}, [], null, true])),
            r#"["a", 1, 2.0, %{}, [], nil, true]"#
        );
        assert_eq!(
            value(&json!("q\"uo\\te\n é #{x}")),
            r#""q\"uo\\te\n é \#{x}""#
        );
        assert_eq!(value(&json!("a\u{1}")), "<<97, 1>>");
        assert_eq!(value(&json!("a\u{200b}\u{a0}")), "\"a\\u200B\\u00A0\"");
    }

    #[test]
    fn floats_match_float_to_string() {
        for (f, want) in [
            (1.0e15, "1000000000000000.0"),
            (1.0e16, "1.0e16"),
            (1.234_567_890_123_456_8e17, "1.2345678901234568e17"),
            (0.0001, "0.0001"),
            (1.0e-5, "1.0e-5"),
            (0.00012, "1.2e-4"),
            (123_456_789.123, "123456789.123"),
            (-0.5, "-0.5"),
            (0.1, "0.1"),
            (1.5, "1.5"),
            (100.0, "100.0"),
        ] {
            assert_eq!(float(f), want, "{f}");
        }
    }

    #[test]
    fn float_to_string_matches_fwrite_g() {
        // `:io_lib_format.fwrite_g/1` at OTP 28.
        for (f, want) in [
            (1.0e15, "1.0e15"),
            (1.0e16, "1.0e16"),
            (123_456_789_012_345.0, "123456789012345.0"),
            (1_234_567_890_123_456.0, "1234567890123456.0"),
            (100.0, "100.0"),
            (1000.0, "1.0e3"),
            (99999.0, "99999.0"),
            (100_000.0, "1.0e5"),
            (120_000.0, "1.2e5"),
            (-1000.0, "-1.0e3"),
            (1.0e20, "1.0e20"),
            (1.0e-5, "1.0e-5"),
            (0.0001, "0.0001"),
            (0.001_234, "0.001234"),
            (12_345.678, "12345.678"),
            (1.5e300, "1.5e300"),
            (2.0e-10, "2.0e-10"),
            (-0.0, "-0.0"),
            (0.0, "0.0"),
            (12.5, "12.5"),
        ] {
            assert_eq!(float_to_string(f), want, "{f}");
        }
    }

    #[test]
    fn the_limit_is_a_budget_handed_down() {
        // 3 spent on the tuple's elements before the body: 47 for the map, 46
        // for its first value, and the list is the second entry: 44 items.
        let list: Vec<u32> = (1..=60).collect();
        let body = json!({"data": {"f": 1.5, "list": list}});
        let text = http_error(401, &body, LIMIT);
        assert!(text.contains("43, 44, ...]"), "{text}");
        assert!(!text.contains("45"), "{text}");
    }

    #[test]
    fn long_strings_are_cut() {
        let text = value(&json!("z".repeat(5000)));
        assert_eq!(text.len(), 4096 + 2 + 7);
        assert!(text.ends_with("\" <> ..."));
    }
}

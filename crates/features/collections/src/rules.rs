//! Smart collection rules (Elixir `Mydia.Collections.SmartRules`): the JSON
//! rule format, its validation with Elixir's exact messages, and the
//! translation of each condition into a library [`ItemPredicate`] that
//! keeps the Ecto query's SQL semantics on both backends.
//!
//! ```json
//! {"match_type": "all", "conditions": [{"field": "year", "operator": "gte", "value": 2020}],
//!  "sort": {"field": "year", "direction": "desc"}, "limit": 100}
//! ```

use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveTime, TimeZone as _, Utc};
use mydia_library::filter::{CmpOp, FilterValue, ItemField, ItemPredicate, ItemQuery, ItemSort};
use serde_json::{Map, Value};

use crate::inspect::{inspect, to_string};

/// `@valid_fields`.
pub const VALID_FIELDS: &[&str] = &[
    "category",
    "type",
    "year",
    "title",
    "monitored",
    "metadata.vote_average",
    "metadata.genres",
    "metadata.original_language",
    "metadata.status",
    "inserted_at",
];

/// `@valid_operators`.
pub const VALID_OPERATORS: &[&str] = &[
    "eq",
    "gt",
    "gte",
    "lt",
    "lte",
    "in",
    "not_in",
    "contains",
    "contains_any",
    "between",
    "within_last",
];

/// `@valid_sort_fields`.
pub const VALID_SORT_FIELDS: &[&str] = &["title", "year", "rating", "added_date", "position"];

const STRING_FIELDS: &[&str] = &[
    "category",
    "type",
    "title",
    "metadata.original_language",
    "metadata.status",
];
const NUMERIC_FIELDS: &[&str] = &["year", "metadata.vote_average"];
const BOOLEAN_FIELDS: &[&str] = &["monitored"];
const DATE_FIELDS: &[&str] = &["inserted_at"];
const VALID_TYPE_VALUES: &[&str] = &["movie", "tv_show"];

/// Why rules could not be turned into a query (`execute_query/3`'s
/// `{:error, reason}`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RulesError {
    /// The text is not JSON.
    #[error("Invalid JSON")]
    InvalidJson,
    /// Validation failed (`"Invalid rules: " <> joined errors`).
    #[error("Invalid rules: {}", .0.join(", "))]
    Invalid(Vec<String>),
    /// A value does not cast to its column's type (Ecto's `CastError`,
    /// which Elixir rescues: no items, count 0).
    #[error("Query failed: value does not cast")]
    Cast,
}

/// A validated rule set compiled into a library query.
#[derive(Debug, Clone, PartialEq)]
pub struct Compiled {
    /// The conditions combined by `match_type`; `True` without conditions.
    pub predicate: ItemPredicate,
    pub sort: Option<(ItemSort, bool)>,
    /// The rules' own `limit`.
    pub limit: Option<u64>,
}

impl Compiled {
    /// `execute_query/3`'s query: an explicit `limit` replaces the rules'
    /// own; `offset` applies only when positive.
    pub fn query(&self, limit: Option<u64>, offset: Option<u64>) -> ItemQuery {
        ItemQuery {
            predicate: self.predicate.clone(),
            sort: self.sort.clone(),
            limit: limit.or(self.limit).filter(|l| *l > 0),
            offset: offset.filter(|o| *o > 0),
        }
    }
}

/// `validate/1` over text: `Invalid JSON` or the validation errors.
pub fn validate_text(text: &str) -> Result<Value, Vec<String>> {
    let value: Value = serde_json::from_str(text).map_err(|_| vec!["Invalid JSON".to_owned()])?;
    validate(&value)?;
    Ok(value)
}

/// `validate/1`: `Ok` or the error messages in Elixir's order (built with
/// prepends and appends, reversed at the end).
pub fn validate(rules: &Value) -> Result<(), Vec<String>> {
    let Value::Object(rules) = rules else {
        return Err(vec!["Rules must be a map or JSON string".to_owned()]);
    };
    let mut errors: Vec<String> = Vec::new();
    match rules.get("match_type") {
        None | Some(Value::Null) => {}
        Some(Value::String(t)) if t == "all" || t == "any" => {}
        Some(_) => errors.insert(0, "match_type must be 'all' or 'any'".to_owned()),
    }
    match rules.get("conditions") {
        None | Some(Value::Null) => {}
        Some(Value::Array(conditions)) => {
            for (idx, condition) in conditions.iter().enumerate() {
                errors.extend(validate_condition(condition, idx));
            }
        }
        Some(_) => errors.insert(0, "conditions must be a list".to_owned()),
    }
    match rules.get("sort") {
        None | Some(Value::Null) => {}
        Some(Value::Object(sort)) => errors.extend(validate_sort(sort)),
        Some(_) => errors.insert(0, "sort must be an object".to_owned()),
    }
    match rules.get("limit") {
        None | Some(Value::Null) => {}
        Some(limit) if positive_integer(limit).is_some() => {}
        Some(_) => errors.insert(0, "limit must be a positive integer".to_owned()),
    }
    if errors.is_empty() {
        Ok(())
    } else {
        errors.reverse();
        Err(errors)
    }
}

/// `is_integer(v) and v > 0`.
fn positive_integer(v: &Value) -> Option<u64> {
    v.as_u64().filter(|n| *n > 0)
}

fn field_in(field: Option<&Value>, set: &[&str]) -> bool {
    matches!(field, Some(Value::String(f)) if set.contains(&f.as_str()))
}

fn present(v: Option<&Value>) -> Option<&Value> {
    v.filter(|v| !v.is_null())
}

/// `List.wrap/1`.
fn wrap(value: &Value) -> Vec<&Value> {
    match value {
        Value::Array(items) => items.iter().collect(),
        Value::Null => Vec::new(),
        other => vec![other],
    }
}

fn validate_condition(condition: &Value, idx: usize) -> Vec<String> {
    let Value::Object(condition) = condition else {
        return vec![format!("conditions[{idx}]: must be an object")];
    };
    let prefix = format!("conditions[{idx}]");
    let mut errors: Vec<String> = Vec::new();
    let field = present(condition.get("field"));
    let operator = present(condition.get("operator"));
    let value = present(condition.get("value"));

    match field {
        None => errors.insert(0, format!("{prefix}: field is required")),
        Some(f) if !field_in(Some(f), VALID_FIELDS) => {
            errors.insert(0, format!("{prefix}: unknown field '{}'", to_string(f)));
        }
        Some(_) => {}
    }
    match operator {
        None => errors.insert(0, format!("{prefix}: operator is required")),
        Some(o) if !field_in(Some(o), VALID_OPERATORS) => {
            errors.insert(0, format!("{prefix}: unknown operator '{}'", to_string(o)));
        }
        Some(_) => {}
    }
    let op_is = |names: &[&str]| field_in(operator, names);
    match value {
        None => errors.insert(0, format!("{prefix}: value is required")),
        Some(v) if op_is(&["in", "not_in", "contains_any"]) && !v.is_array() => {
            let op = to_string(operator.unwrap_or(&Value::Null));
            errors.insert(
                0,
                format!("{prefix}: value must be a list for operator '{op}'"),
            );
        }
        Some(v) if op_is(&["between"]) && v.as_array().is_none_or(|a| a.len() != 2) => {
            errors.insert(
                0,
                format!("{prefix}: value must be a [min, max] list for 'between'"),
            );
        }
        Some(_) => {}
    }
    if let Some(msg) = field_value_type_error(field, value, operator, &prefix) {
        errors.insert(0, msg);
    }
    errors
}

fn list_of(values: Vec<&Value>) -> Value {
    Value::Array(values.into_iter().cloned().collect())
}

/// `validate_field_value_type/5`: at most one message.
fn field_value_type_error(
    field: Option<&Value>,
    value: Option<&Value>,
    operator: Option<&Value>,
    prefix: &str,
) -> Option<String> {
    let (Some(field_v), Some(value)) = (field, value) else {
        return None;
    };
    let is_op = |name: &str| matches!(operator, Some(Value::String(o)) if o == name);
    let list_op = is_op("in") || is_op("not_in");
    let field_s = to_string(field_v);
    let in_set = |set: &[&str]| field_in(Some(field_v), set);

    if is_op("within_last") && !in_set(DATE_FIELDS) {
        return Some(format!(
            "{prefix}: within_last is only valid on date fields"
        ));
    }
    if is_op("within_last") {
        return positive_integer(value).is_none().then(|| {
            format!(
                "{prefix}: {field_s} within_last requires a positive whole number of days, got: {}",
                inspect(value)
            )
        });
    }
    if in_set(&["type"]) && list_op {
        let invalid: Vec<String> = wrap(value)
            .into_iter()
            .filter(|v| !field_in(Some(v), VALID_TYPE_VALUES))
            .map(to_string)
            .collect();
        return (!invalid.is_empty()).then(|| {
            format!(
                "{prefix}: invalid type value(s): {}. Valid values: {}",
                invalid.join(", "),
                VALID_TYPE_VALUES.join(", ")
            )
        });
    }
    if in_set(&["type"]) {
        return (!field_in(Some(value), VALID_TYPE_VALUES)).then(|| {
            format!(
                "{prefix}: invalid type value '{}'. Valid values: {}",
                to_string(value),
                VALID_TYPE_VALUES.join(", ")
            )
        });
    }
    if in_set(STRING_FIELDS) && list_op {
        let invalid: Vec<&Value> = wrap(value).into_iter().filter(|v| !v.is_string()).collect();
        return (!invalid.is_empty()).then(|| {
            format!(
                "{prefix}: {field_s} requires text values, got: {}",
                inspect(&list_of(invalid))
            )
        });
    }
    if in_set(STRING_FIELDS) {
        return (!value.is_string()).then(|| {
            format!(
                "{prefix}: {field_s} requires a text value, got: {}",
                inspect(value)
            )
        });
    }
    if in_set(NUMERIC_FIELDS) && is_op("between") {
        let ok = matches!(value, Value::Array(a) if a.len() == 2 && a.iter().all(Value::is_number));
        return (!ok).then(|| format!("{prefix}: {field_s} between requires two numeric values"));
    }
    if in_set(NUMERIC_FIELDS) && list_op {
        let invalid: Vec<&Value> = wrap(value).into_iter().filter(|v| !v.is_number()).collect();
        return (!invalid.is_empty()).then(|| {
            format!(
                "{prefix}: {field_s} requires numeric values, got: {}",
                inspect(&list_of(invalid))
            )
        });
    }
    if in_set(NUMERIC_FIELDS) {
        return (!value.is_number()).then(|| {
            format!(
                "{prefix}: {field_s} requires a numeric value, got: {}",
                inspect(value)
            )
        });
    }
    if in_set(BOOLEAN_FIELDS) {
        return (!value.is_boolean()).then(|| {
            format!(
                "{prefix}: {field_s} requires true or false, got: {}",
                inspect(value)
            )
        });
    }
    None
}

fn validate_sort(sort: &Map<String, Value>) -> Vec<String> {
    let mut errors = Vec::new();
    match present(sort.get("field")) {
        None => {}
        Some(f) if field_in(Some(f), VALID_SORT_FIELDS) => {}
        Some(f) => errors.insert(0, format!("sort.field '{}' is invalid", to_string(f))),
    }
    match present(sort.get("direction")) {
        None => {}
        Some(d) if field_in(Some(d), &["asc", "desc"]) => {}
        Some(d) => errors.insert(0, format!("sort.direction '{}' is invalid", to_string(d))),
    }
    errors
}

/// `SmartRules.query/1` over text: the compiled rules, or why not.
pub fn compile_text(text: &str, now: DateTime<Utc>) -> Result<Compiled, RulesError> {
    let value: Value = serde_json::from_str(text).map_err(|_| RulesError::InvalidJson)?;
    compile(&value, now)
}

/// `SmartRules.query/1` plus its sort and limit. `now` anchors
/// `within_last`.
pub fn compile(rules: &Value, now: DateTime<Utc>) -> Result<Compiled, RulesError> {
    validate(rules).map_err(RulesError::Invalid)?;
    let Value::Object(map) = rules else {
        return Err(RulesError::InvalidJson);
    };
    let any = matches!(map.get("match_type"), Some(Value::String(t)) if t == "any");
    let conditions = match map.get("conditions") {
        Some(Value::Array(c)) => c.as_slice(),
        _ => &[],
    };
    let mut parts = Vec::with_capacity(conditions.len());
    for condition in conditions {
        let Value::Object(c) = condition else {
            continue;
        };
        let field = c.get("field").and_then(Value::as_str).unwrap_or("");
        let op = c.get("operator").and_then(Value::as_str).unwrap_or("");
        let value = c.get("value").unwrap_or(&Value::Null);
        parts.push(condition_predicate(field, op, value, now)?);
    }
    let predicate = if parts.is_empty() {
        ItemPredicate::True
    } else if any {
        ItemPredicate::Or(parts)
    } else {
        ItemPredicate::And(parts)
    };
    Ok(Compiled {
        predicate,
        sort: sort(map),
        limit: map.get("limit").and_then(positive_integer),
    })
}

/// `apply_sort/2`: `title`, `year`, `added_date` and `rating`; anything
/// else (including `position`) leaves the database order.
fn sort(rules: &Map<String, Value>) -> Option<(ItemSort, bool)> {
    let Some(Value::Object(sort)) = rules.get("sort") else {
        return None;
    };
    let field = sort.get("field")?.as_str()?;
    let asc = match sort.get("direction") {
        None => true,
        Some(Value::String(d)) if d == "asc" => true,
        Some(Value::String(d)) if d == "desc" => false,
        Some(_) => return None,
    };
    let key = match field {
        "title" => ItemSort::Title,
        "year" => ItemSort::Year,
        "added_date" => ItemSort::InsertedAt,
        "rating" => ItemSort::MetaNumber("vote_average".to_owned()),
        _ => return None,
    };
    Some((key, asc))
}

fn text(v: &Value) -> FilterValue {
    FilterValue::Text(to_string(v))
}

/// A value bound to an integer column: Ecto fails to cast a float (or
/// anything else) to `:integer`.
fn integer(v: &Value) -> Result<FilterValue, RulesError> {
    v.as_i64().map(FilterValue::Int).ok_or(RulesError::Cast)
}

fn integers(values: &[Value]) -> Result<Vec<FilterValue>, RulesError> {
    values.iter().map(integer).collect()
}

/// A value bound against a JSON number (no cast).
fn number(v: &Value) -> Result<FilterValue, RulesError> {
    if let Some(i) = v.as_i64() {
        Ok(FilterValue::Int(i))
    } else if let Some(f) = v.as_f64() {
        Ok(FilterValue::Float(f))
    } else {
        Err(RulesError::Cast)
    }
}

fn cmp(op: &str) -> CmpOp {
    match op {
        "gt" => CmpOp::Gt,
        "gte" => CmpOp::Gte,
        "lt" => CmpOp::Lt,
        "lte" => CmpOp::Lte,
        _ => CmpOp::Eq,
    }
}

fn meta(key: &str) -> ItemField {
    ItemField::MetaText(key.to_owned())
}

/// `OR` of `field = value` for every value, starting from `false`.
fn any_equal(field: &ItemField, values: &[Value]) -> ItemPredicate {
    ItemPredicate::Or(
        values
            .iter()
            .map(|v| ItemPredicate::Cmp(field.clone(), CmpOp::Eq, text(v)))
            .collect(),
    )
}

fn genre(v: &Value) -> ItemPredicate {
    ItemPredicate::Like(meta("genres"), format!("%\"{}\"%", to_string(v)))
}

/// `build_dynamic/3`, clause by clause; unknown combinations are `true`.
fn condition_predicate(
    field: &str,
    op: &str,
    value: &Value,
    now: DateTime<Utc>,
) -> Result<ItemPredicate, RulesError> {
    use ItemPredicate as P;
    let empty = Vec::new();
    let list = value.as_array();
    let items = list.unwrap_or(&empty);
    let pair = list.filter(|l| l.len() == 2);
    let column = |f: &str| {
        if f == "category" {
            ItemField::Category
        } else {
            ItemField::Type
        }
    };
    let vote = || ItemField::MetaNumber("vote_average".to_owned());
    let key = field.trim_start_matches("metadata.");
    Ok(match (field, op) {
        ("category" | "type", "eq") => P::Cmp(column(field), CmpOp::Eq, text(value)),
        ("category" | "type", "in") if list.is_some() => {
            P::In(column(field), items.iter().map(text).collect())
        }
        ("category" | "type", "not_in") if list.is_some() => {
            P::NotIn(column(field), items.iter().map(text).collect())
        }
        ("year", "eq" | "gt" | "gte" | "lt" | "lte") => {
            P::Cmp(ItemField::Year, cmp(op), integer(value)?)
        }
        ("year", "between") if pair.is_some() => P::And(vec![
            P::Cmp(ItemField::Year, CmpOp::Gte, integer(&items[0])?),
            P::Cmp(ItemField::Year, CmpOp::Lte, integer(&items[1])?),
        ]),
        ("year", "in") if list.is_some() => P::In(ItemField::Year, integers(items)?),
        ("year", "not_in") if list.is_some() => P::Or(vec![
            P::IsNull(ItemField::Year),
            P::NotIn(ItemField::Year, integers(items)?),
        ]),
        ("title", "eq") => P::Cmp(ItemField::Title, CmpOp::Eq, text(value)),
        ("title", "contains") => P::Like(
            ItemField::LowerTitle,
            format!("%{}%", to_string(value).to_lowercase()),
        ),
        ("monitored", "eq") if value.is_boolean() => P::Cmp(
            ItemField::Monitored,
            CmpOp::Eq,
            FilterValue::Bool(value.as_bool().unwrap_or(false)),
        ),
        ("metadata.vote_average", "gte" | "gt" | "lte" | "lt" | "eq") => {
            P::Cmp(vote(), cmp(op), number(value)?)
        }
        ("metadata.vote_average", "between") if pair.is_some() => P::And(vec![
            P::Cmp(vote(), CmpOp::Gte, number(&items[0])?),
            P::Cmp(vote(), CmpOp::Lte, number(&items[1])?),
        ]),
        ("metadata.genres", "contains") => genre(value),
        ("metadata.genres", "contains_any") if list.is_some() => {
            P::Or(items.iter().map(genre).collect())
        }
        ("metadata.original_language" | "metadata.status", "eq") if value.is_string() => {
            P::Cmp(meta(key), CmpOp::Eq, text(value))
        }
        ("metadata.original_language" | "metadata.status", "in") if list.is_some() => {
            any_equal(&meta(key), items)
        }
        // A row without the value is not one of the excluded ones, so it
        // stays (a bare NOT would be NULL and drop it).
        ("metadata.original_language" | "metadata.status", "not_in") if list.is_some() => {
            P::Or(vec![
                P::IsNull(meta(key)),
                P::Not(Box::new(any_equal(&meta(key), items))),
            ])
        }
        ("inserted_at", "gte" | "lte" | "gt" | "lt") => {
            match value.as_str().and_then(parse_iso_datetime) {
                Some(at) => P::Cmp(ItemField::InsertedAt, cmp(op), FilterValue::Time(at)),
                None => P::True,
            }
        }
        ("inserted_at", "within_last") => match positive_integer(value) {
            Some(days) => {
                // SIMPLIFIED(page:/collections): days are capped at a million
                // so the date stays representable; Elixir has no cap
                // (unobservable for real libraries).
                let days = i64::try_from(days).unwrap_or(i64::MAX).min(1_000_000);
                P::Cmp(
                    ItemField::InsertedAt,
                    CmpOp::Gte,
                    FilterValue::Time(now - Duration::days(days)),
                )
            }
            None => P::True,
        },
        _ => P::True,
    })
}

/// `DateTime.from_iso8601/1`: an ISO 8601 timestamp with an offset, as
/// Elixir accepts it: `YYYY-MM-DD` with `T` or a space, `HH:MM:SS`, optional
/// `.` or `,` fractional seconds, and `Z`, `+HH`, `+HHMM` or `+HH:MM`
/// (and the `-` forms). `-00:00` is refused (Elixir's ISO parser does).
/// Fractional seconds are truncated to microseconds, as Elixir's
/// `DateTime` struct stores them.
pub(crate) fn parse_iso_datetime(value: &str) -> Option<DateTime<Utc>> {
    let b = value.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let digits = |from: usize, to: usize| -> Option<u32> {
        let s = value.get(from..to)?;
        if !s.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    };
    let year: i32 = value.get(0..4)?.parse().ok()?;
    let date = NaiveDate::from_ymd_opt(year, digits(5, 7)?, digits(8, 10)?)?;
    let mut pos = 19;
    let mut micros = 0u32;
    if let Some(&sep) = b.get(pos)
        && matches!(sep, b'.' | b',')
    {
        pos += 1;
        let start = pos;
        while b.get(pos).is_some_and(u8::is_ascii_digit) {
            pos += 1;
        }
        if pos == start {
            return None;
        }
        let frac = &value[start..pos];
        let mut six = String::new();
        six.extend(frac.bytes().take(6).map(char::from));
        while six.len() < 6 {
            six.push('0');
        }
        micros = six.parse().ok()?;
    }
    let nanos = micros.checked_mul(1_000)?;
    let time =
        NaiveTime::from_hms_nano_opt(digits(11, 13)?, digits(14, 16)?, digits(17, 19)?, nanos)?;
    let offset_seconds = parse_offset(value.get(pos..)?)?;
    let offset = FixedOffset::east_opt(offset_seconds)?;
    offset
        .from_local_datetime(&date.and_time(time))
        .single()
        .map(|d| d.with_timezone(&Utc))
}

/// An ISO 8601 offset suffix: `Z`, `+HH`, `+HHMM`, `+HH:MM` (and `-` forms).
fn parse_offset(s: &str) -> Option<i32> {
    if s == "Z" {
        return Some(0);
    }
    let (sign, rest) = match s.as_bytes().first()? {
        b'+' => (1i32, s.get(1..)?),
        b'-' => (-1i32, s.get(1..)?),
        _ => return None,
    };
    let numeric = |part: &str| -> Option<i32> {
        if part.is_empty() || !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let (hours, minutes) = match rest.len() {
        2 => (numeric(rest)?, 0),
        4 => (numeric(rest.get(..2)?)?, numeric(rest.get(2..)?)?),
        5 => {
            if rest.as_bytes().get(2) != Some(&b':') {
                return None;
            }
            (numeric(rest.get(..2)?)?, numeric(rest.get(3..)?)?)
        }
        _ => return None,
    };
    if hours > 23 || minutes > 59 {
        return None;
    }
    let seconds = hours * 3600 + minutes * 60;
    if sign < 0 && seconds == 0 {
        return None;
    }
    Some(sign * seconds)
}

/// `Collection.changeset/2`'s smart rules check: the text must decode and
/// hold a non-empty `conditions` list.
pub fn changeset_error(text: &str) -> Option<&'static str> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => match map.get("conditions") {
            Some(Value::Array(c)) if !c.is_empty() => None,
            _ => Some("smart collections require at least one rule condition"),
        },
        Ok(_) => Some("smart collections require at least one rule condition"),
        Err(_) => Some("must be valid JSON"),
    }
}

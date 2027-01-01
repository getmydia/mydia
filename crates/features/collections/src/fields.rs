//! The rules editor's vocabulary (Elixir `Mydia.Collections.SmartRulesFields`):
//! field definitions, operators and their labels, value options read from
//! the library, and `supported_condition?/1`.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

/// One `{value, label}` option.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq, Eq)]
pub struct ValueOption {
    pub value: String,
    pub label: String,
}

/// A number input's bounds.
#[derive(Debug, Clone, Copy, Serialize, ToSchema, PartialEq)]
pub struct InputOpts {
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

/// One field of `field_definitions/0`.
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq)]
pub struct FieldDef {
    pub name: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    /// `enum`, `number`, `text`, `boolean` or `date`.
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub operators: Vec<&'static str>,
    /// Whether the field has a value provider (see `value_options`).
    pub has_values: bool,
    pub input_opts: Option<InputOpts>,
}

/// Every field, in Elixir's display order within groups.
pub fn definitions() -> Vec<FieldDef> {
    let def = |name, label, group, kind, operators: &[&'static str], has_values| FieldDef {
        name,
        label,
        group,
        kind,
        operators: operators.to_vec(),
        has_values,
        input_opts: None,
    };
    let mut rating = def(
        "metadata.vote_average",
        "Rating",
        "Metadata",
        "number",
        &["eq", "gt", "gte", "lt", "lte", "between"],
        false,
    );
    rating.input_opts = Some(InputOpts {
        min: 0.0,
        max: 10.0,
        step: 0.1,
    });
    vec![
        def(
            "type",
            "Type",
            "Basic",
            "enum",
            &["eq", "in", "not_in"],
            true,
        ),
        def(
            "category",
            "Category",
            "Basic",
            "enum",
            &["eq", "in", "not_in"],
            true,
        ),
        def(
            "year",
            "Year",
            "Basic",
            "number",
            &["eq", "gt", "gte", "lt", "lte", "between"],
            false,
        ),
        def(
            "title",
            "Title",
            "Basic",
            "text",
            &["eq", "contains"],
            false,
        ),
        def("monitored", "Monitored", "Basic", "boolean", &["eq"], true),
        rating,
        def(
            "metadata.genres",
            "Genre",
            "Metadata",
            "enum",
            &["contains", "contains_any"],
            true,
        ),
        def(
            "metadata.original_language",
            "Language",
            "Metadata",
            "enum",
            &["eq", "in", "not_in"],
            true,
        ),
        def(
            "metadata.status",
            "Status",
            "Metadata",
            "enum",
            &["eq", "in", "not_in"],
            true,
        ),
        def(
            "inserted_at",
            "Date Added",
            "Dates",
            "date",
            &["gt", "gte", "lt", "lte", "within_last"],
            false,
        ),
    ]
}

/// `get_operators/1`: the field's operators, or the generic list for an
/// unknown field.
pub fn operators(field: &str) -> Vec<&'static str> {
    definitions()
        .into_iter()
        .find(|d| d.name == field)
        .map_or_else(
            || {
                vec![
                    "eq", "gt", "gte", "lt", "lte", "in", "not_in", "contains", "between",
                ]
            },
            |d| d.operators,
        )
}

/// `operator_labels/0`.
pub const OPERATOR_LABELS: &[(&str, &str)] = &[
    ("eq", "equals"),
    ("gt", "greater than"),
    ("gte", "at least"),
    ("lt", "less than"),
    ("lte", "at most"),
    ("in", "is one of"),
    ("not_in", "is not one of"),
    ("contains", "contains"),
    ("contains_any", "contains any of"),
    ("between", "between"),
    ("within_last", "in the last (days)"),
];

/// `supported_operator?/2`.
pub fn supported_operator(field: &str, operator: &str) -> bool {
    matches!((field, operator), ("year", "in" | "not_in")) || operators(field).contains(&operator)
}

/// `supported_condition?/1`: a supported field/operator pair, and for date
/// comparisons a value that parses (so it never falls back to `true`).
pub fn supported_condition(condition: &Value) -> bool {
    let Value::Object(c) = condition else {
        return false;
    };
    let field = c.get("field");
    let operator = c.get("operator");
    if let (Some(Value::String(f)), Some(Value::String(op))) = (field, operator)
        && f == "inserted_at"
        && ["gt", "gte", "lt", "lte"].contains(&op.as_str())
        && c.contains_key("value")
    {
        return c
            .get("value")
            .and_then(Value::as_str)
            .is_some_and(|v| crate::rules::parse_iso_datetime(v).is_some());
    }
    // `to_string(&1) == operator` never holds for a non-string operator.
    match (
        field.and_then(Value::as_str),
        operator.and_then(Value::as_str),
    ) {
        (Some(f), Some(op)) => supported_operator(f, op),
        _ => false,
    }
}

/// `MediaCategory.all/0` with `label/1`.
pub const CATEGORIES: &[(&str, &str)] = &[
    ("movie", "Movie"),
    ("anime_movie", "Anime Movie"),
    ("cartoon_movie", "Cartoon Movie"),
    ("tv_show", "TV Show"),
    ("anime_series", "Anime Series"),
    ("cartoon_series", "Cartoon Series"),
];

/// `language_values/0`'s names.
const LANGUAGE_NAMES: &[(&str, &str)] = &[
    ("en", "English"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("de", "German"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("zh", "Chinese"),
    ("ru", "Russian"),
    ("hi", "Hindi"),
    ("ar", "Arabic"),
    ("th", "Thai"),
    ("tr", "Turkish"),
    ("pl", "Polish"),
    ("nl", "Dutch"),
    ("sv", "Swedish"),
    ("da", "Danish"),
    ("no", "Norwegian"),
    ("fi", "Finnish"),
    ("id", "Indonesian"),
    ("vi", "Vietnamese"),
    ("cs", "Czech"),
    ("el", "Greek"),
    ("he", "Hebrew"),
    ("hu", "Hungarian"),
    ("ro", "Romanian"),
    ("uk", "Ukrainian"),
    ("ms", "Malay"),
    ("tl", "Tagalog"),
    ("ta", "Tamil"),
    ("te", "Telugu"),
    ("bn", "Bengali"),
    ("cn", "Cantonese"),
    ("sq", "Albanian"),
    ("eu", "Basque"),
    ("bs", "Bosnian"),
    ("bg", "Bulgarian"),
    ("ca", "Catalan"),
    ("hr", "Croatian"),
    ("et", "Estonian"),
    ("gl", "Galician"),
    ("ka", "Georgian"),
    ("is", "Icelandic"),
    ("lv", "Latvian"),
    ("lt", "Lithuanian"),
    ("mk", "Macedonian"),
    ("ml", "Malayalam"),
    ("fa", "Persian"),
    ("sr", "Serbian"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("ur", "Urdu"),
];

fn opt(value: &str, label: &str) -> ValueOption {
    ValueOption {
        value: value.to_owned(),
        label: label.to_owned(),
    }
}

/// Builds `value_options/0` from the library's metadata values: `genres`
/// (every string of each list), `original_language` and `status`
/// (strings), each distinct and sorted.
pub fn value_options(
    genres: &[Value],
    languages: &[Value],
    statuses: &[Value],
) -> BTreeMap<String, Vec<ValueOption>> {
    let mut out = BTreeMap::new();
    out.insert(
        "type".to_owned(),
        vec![opt("movie", "Movie"), opt("tv_show", "TV Show")],
    );
    out.insert(
        "category".to_owned(),
        CATEGORIES.iter().map(|(v, l)| opt(v, l)).collect(),
    );
    out.insert(
        "monitored".to_owned(),
        vec![
            opt("true", "Yes (Monitored)"),
            opt("false", "No (Not Monitored)"),
        ],
    );
    let distinct = |values: Vec<String>| {
        let mut v = values;
        v.sort();
        v.dedup();
        v
    };
    let genre_names = distinct(
        genres
            .iter()
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
    );
    out.insert(
        "metadata.genres".to_owned(),
        genre_names.iter().map(|g| opt(g, g)).collect(),
    );
    let strings = |values: &[Value]| {
        distinct(
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        )
    };
    out.insert(
        "metadata.original_language".to_owned(),
        strings(languages)
            .iter()
            .map(|code| {
                let name = LANGUAGE_NAMES
                    .iter()
                    .find(|(c, _)| c == code)
                    .map_or_else(|| code.to_uppercase(), |(_, n)| (*n).to_owned());
                opt(code, &name)
            })
            .collect(),
    );
    out.insert(
        "metadata.status".to_owned(),
        strings(statuses).iter().map(|s| opt(s, s)).collect(),
    );
    out
}

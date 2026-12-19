//! `parity release-parse` and `parity release-diff`: the release parser's
//! differential test.
//!
//! The Elixir parser (`Mydia.Library.ReleaseParser`) and the Rust port
//! (`mydia_release_parser::parse`) parse the same list of release names and
//! each write a normalized dump: a JSON array of `{"input", "result"}`, where
//! `result` is the parse result without `original_filename`. `release-diff`
//! compares the two dumps field by field (floats within [`FLOAT_TOLERANCE`])
//! and fails on any difference not covered by an entry in
//! `parity/release-parser/exceptions.toml`. Every exception needs a reason,
//! and an exception that matches no difference is stale and fails too.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, bail};
use mydia_release_parser::{
    DetectionMethod, EngineFlags, ExternalProvider, HdrBase, MediaType, ParsedFileInfo,
};
use serde::Deserialize;
use serde_json::{Map, Number, Value, json};

/// Confidence floats are compared with this relative tolerance; every other
/// field must match exactly.
pub const FLOAT_TOLERANCE: f64 = 1e-9;

/// Reads the JSON array of release-name strings a dump is made from.
pub fn parse_inputs(text: &str) -> Result<Vec<String>> {
    serde_json::from_str(text).context("parsing the release-name inputs (a JSON array of strings)")
}

/// Parses every input with the Rust port and returns the normalized dump.
pub fn dump(inputs: &[String]) -> Result<String> {
    let entries: Vec<Value> = inputs
        .iter()
        .map(|input| {
            json!({
                "input": input,
                "result": normalize(&mydia_release_parser::parse(input)),
            })
        })
        .collect();
    Ok(serde_json::to_string_pretty(&entries)?)
}

/// The normalized JSON shape both sides write for one parse result.
pub fn normalize(result: &ParsedFileInfo) -> Value {
    let quality = json!({
        "resolution": result.quality.resolution.as_deref(),
        "source": result.quality.source.as_deref(),
        "codec": result.quality.codec.as_deref(),
        "audio": result.quality.audio.as_deref(),
        "hdr_format": result.quality.hdr_format.map(hdr_base),
        "dolby_vision": result.quality.dolby_vision,
        "proper": result.quality.proper,
        "repack": result.quality.repack,
    });
    let field_confidence = result
        .field_confidence
        .as_ref()
        .map_or(Value::Null, |fields| {
            let map: Map<String, Value> = fields
                .iter()
                .map(|(field, confidence)| (field.clone(), number(*confidence)))
                .collect();
            Value::Object(map)
        });
    let engine_flags = result.engine_flags.as_ref().and_then(engine_flags);

    json!({
        "type": media_type(result.r#type),
        "title": result.title.as_deref(),
        "year": result.year,
        "season": result.season,
        "episodes": result.episodes.as_deref(),
        "quality": quality,
        "release_group": result.release_group.as_deref(),
        "confidence": number(result.confidence),
        "external_id": result.external_id.as_deref(),
        "external_provider": result.external_provider.map(external_provider),
        "is_sample": result.is_sample,
        "is_trailer": result.is_trailer,
        "is_extra": result.is_extra,
        "detection_method": result.detection_method.map(detection_method),
        "detected_folder": result.detected_folder.as_deref(),
        "field_confidence": field_confidence,
        "engine_flags": engine_flags,
    })
}

fn number(value: f64) -> Value {
    Number::from_f64(value).map_or(Value::Null, Value::Number)
}

fn media_type(value: MediaType) -> &'static str {
    match value {
        MediaType::Movie => "movie",
        MediaType::TvShow => "tv_show",
        MediaType::Unknown => "unknown",
    }
}

fn external_provider(value: ExternalProvider) -> &'static str {
    match value {
        ExternalProvider::Tmdb => "tmdb",
        ExternalProvider::Tvdb => "tvdb",
        ExternalProvider::Imdb => "imdb",
    }
}

fn detection_method(value: DetectionMethod) -> &'static str {
    match value {
        DetectionMethod::Filename => "filename",
        DetectionMethod::Folder => "folder",
        DetectionMethod::Duration => "duration",
    }
}

fn hdr_base(value: HdrBase) -> &'static str {
    match value {
        HdrBase::Hdr10 => "hdr10",
        HdrBase::Hdr10Plus => "hdr10_plus",
        HdrBase::Hlg => "hlg",
    }
}

fn engine_flags(flags: &EngineFlags) -> Option<Value> {
    let mut map = Map::new();
    if flags.binding_suspect {
        map.insert("binding_suspect".to_owned(), Value::Bool(true));
    }
    if let Some(title) = &flags.parsed_title_unbound {
        map.insert(
            "parsed_title_unbound".to_owned(),
            Value::String(title.clone()),
        );
    }
    if flags.season_out_of_range {
        map.insert("season_out_of_range".to_owned(), Value::Bool(true));
    }
    (!map.is_empty()).then_some(Value::Object(map))
}

/// One difference between the Elixir and Rust results for one input.
#[derive(Debug)]
pub struct Difference {
    pub input: String,
    /// Dotted path into the result (`quality.source`, `episodes[0]`); empty
    /// when the whole result is replaced (never produced by [`diff_values`]).
    pub path: String,
    pub left: Option<Value>,
    pub right: Option<Value>,
}

/// One differing input and the documented exception that covers it.
#[derive(Debug)]
pub struct Excepted {
    pub difference: Difference,
    pub reason: String,
}

/// One entry of `parity/release-parser/exceptions.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exception {
    /// The release name the difference is for.
    pub input: String,
    /// Why the two parsers may differ here.
    pub reason: String,
    /// Dotted field paths the exception covers; empty means every field.
    #[serde(default)]
    pub fields: Vec<String>,
}

/// `parity/release-parser/exceptions.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exceptions {
    #[serde(default)]
    pub exception: Vec<Exception>,
}

impl Exceptions {
    /// Parses the file and requires a reason on every exception.
    pub fn parse(text: &str) -> Result<Self> {
        let config: Self =
            toml::from_str(text).context("parsing the release-parser exceptions file")?;
        for exception in &config.exception {
            if exception.input.is_empty() {
                bail!("release-parser exception has an empty input");
            }
            if exception.reason.trim().is_empty() {
                bail!(
                    "release-parser exception for {:?} has no reason",
                    exception.input
                );
            }
            if exception.fields.iter().any(|field| field.trim().is_empty()) {
                bail!(
                    "release-parser exception for {:?} has an empty field",
                    exception.input
                );
            }
        }
        Ok(config)
    }
}

/// What `release-diff` found between the two dumps.
#[derive(Debug, Default)]
pub struct Comparison {
    /// Number of inputs in each dump.
    pub inputs: usize,
    /// Differences no exception covers.
    pub differences: Vec<Difference>,
    /// Differences an exception covers, with its reason.
    pub excepted: Vec<Excepted>,
    /// Exceptions that matched no difference.
    pub stale: Vec<Exception>,
}

impl Comparison {
    /// The inputs with at least one unexplained difference.
    pub fn mismatched_inputs(&self) -> BTreeSet<&str> {
        self.differences
            .iter()
            .map(|difference| difference.input.as_str())
            .collect()
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DumpEntry {
    input: String,
    result: Value,
}

type Change = (String, Option<Value>, Option<Value>);

/// Compares the Elixir dump (`left_text`) with the Rust dump (`right_text`).
pub fn compare(left_text: &str, right_text: &str, exceptions: &Exceptions) -> Result<Comparison> {
    let left = load(left_text, "Elixir")?;
    let right = load(right_text, "Rust")?;
    let mut comparison = Comparison::default();
    let inputs: BTreeSet<&String> = left.keys().chain(right.keys()).collect();
    comparison.inputs = inputs.len();
    let mut used = vec![false; exceptions.exception.len()];

    for input in inputs {
        let (Some(left_result), Some(right_result)) = (left.get(input), right.get(input)) else {
            let missing = if left.contains_key(input) {
                "Rust"
            } else {
                "Elixir"
            };
            bail!("{missing} dump is missing input {input:?}");
        };
        let mut changes = Vec::new();
        diff_values("", left_result, right_result, &mut changes);
        for (path, left, right) in changes {
            let difference = Difference {
                input: input.clone(),
                path,
                left,
                right,
            };
            let matched = exceptions
                .exception
                .iter()
                .enumerate()
                .find(|(_, exception)| {
                    exception.input == difference.input
                        && (exception.fields.is_empty()
                            || exception
                                .fields
                                .iter()
                                .any(|field| path_is_within(field, &difference.path)))
                });
            match matched {
                Some((index, exception)) => {
                    used[index] = true;
                    comparison.excepted.push(Excepted {
                        difference,
                        reason: exception.reason.clone(),
                    });
                }
                None => comparison.differences.push(difference),
            }
        }
    }

    comparison.stale = exceptions
        .exception
        .iter()
        .zip(&used)
        .filter(|(_, used)| !**used)
        .map(|(exception, _)| exception.clone())
        .collect();
    Ok(comparison)
}

fn load(text: &str, side: &str) -> Result<BTreeMap<String, Value>> {
    let entries: Vec<DumpEntry> =
        serde_json::from_str(text).with_context(|| format!("parsing the {side} dump"))?;
    let mut map = BTreeMap::new();
    for entry in entries {
        if map.insert(entry.input.clone(), entry.result).is_some() {
            bail!("{side} dump repeats input {:?}", entry.input);
        }
    }
    Ok(map)
}

/// Whether an exception's `field` covers a difference at `path`.
fn path_is_within(field: &str, path: &str) -> bool {
    path == field
        || path
            .strip_prefix(field)
            .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('['))
}

fn diff_values(path: &str, left: &Value, right: &Value, out: &mut Vec<Change>) {
    match (left, right) {
        (Value::Object(left_map), Value::Object(right_map)) => {
            let keys: BTreeSet<&String> = left_map.keys().chain(right_map.keys()).collect();
            for key in keys {
                let child = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                match (left_map.get(key), right_map.get(key)) {
                    (Some(left_value), Some(right_value)) => {
                        diff_values(&child, left_value, right_value, out);
                    }
                    (left_value, right_value) => {
                        out.push((child, left_value.cloned(), right_value.cloned()));
                    }
                }
            }
        }
        (Value::Array(left_items), Value::Array(right_items)) => {
            let common = left_items.len().min(right_items.len());
            for (index, (left_value, right_value)) in
                left_items.iter().zip(right_items).take(common).enumerate()
            {
                let child = format!("{path}[{index}]");
                diff_values(&child, left_value, right_value, out);
            }
            for (index, left_item) in left_items.iter().enumerate().skip(common) {
                out.push((format!("{path}[{index}]"), Some(left_item.clone()), None));
            }
            for (index, right_item) in right_items.iter().enumerate().skip(common) {
                out.push((format!("{path}[{index}]"), None, Some(right_item.clone())));
            }
        }
        (Value::Number(left_number), Value::Number(right_number)) => {
            if let (Some(left_value), Some(right_value)) =
                (left_number.as_f64(), right_number.as_f64())
            {
                if !floats_match(left_value, right_value) {
                    out.push((path.to_owned(), Some(left.clone()), Some(right.clone())));
                }
            } else if left != right {
                out.push((path.to_owned(), Some(left.clone()), Some(right.clone())));
            }
        }
        _ => {
            if left != right {
                out.push((path.to_owned(), Some(left.clone()), Some(right.clone())));
            }
        }
    }
}

fn floats_match(left: f64, right: f64) -> bool {
    (left - right).abs() <= FLOAT_TOLERANCE * left.abs().max(right.abs()).max(1.0)
}

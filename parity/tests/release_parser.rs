#![allow(clippy::unwrap_used, reason = "test code")]

use mydia_parity::release_parser::{Exceptions, compare, dump, normalize, parse_inputs};
use serde_json::{Value, json};

const INPUT: &str = "Movie.Title.2020.1080p.BluRay.x264-GROUP.mkv";

fn one_input_dump(transform: impl FnOnce(&mut Value)) -> String {
    let inputs = vec![INPUT.to_owned()];
    let mut entries: Value = serde_json::from_str(&dump(&inputs).unwrap()).unwrap();
    transform(&mut entries[0]["result"]);
    serde_json::to_string(&entries).unwrap()
}

#[test]
fn normalize_writes_the_shared_result_shape() {
    let result = normalize(&mydia_release_parser::parse(INPUT));
    assert_eq!(result["type"], "movie");
    assert_eq!(result["title"], "Movie Title");
    assert_eq!(result["year"], 2020);
    assert_eq!(result["season"], Value::Null);
    assert_eq!(result["episodes"], Value::Null);
    assert_eq!(result["quality"]["resolution"], "1080p");
    assert_eq!(result["quality"]["source"], "BluRay");
    assert_eq!(result["quality"]["codec"], "x264");
    assert_eq!(result["quality"]["hdr_format"], Value::Null);
    assert_eq!(result["quality"]["dolby_vision"], false);
    assert_eq!(result["release_group"], "GROUP");
    assert_eq!(result["confidence"], 1.0);
    assert_eq!(result["field_confidence"]["resolution"], 0.98);
    assert_eq!(result["engine_flags"], Value::Null);
    assert!(result.get("original_filename").is_none());
}

#[test]
fn identical_dumps_match() {
    let inputs = vec![INPUT.to_owned(), "Show.S01E02.720p.mkv".to_owned()];
    let text = dump(&inputs).unwrap();
    let comparison = compare(&text, &text, &Exceptions::default()).unwrap();
    assert_eq!(comparison.inputs, 2);
    assert!(comparison.differences.is_empty());
    assert!(comparison.excepted.is_empty());
    assert!(comparison.stale.is_empty());
}

#[test]
fn differences_are_reported_by_field_path() {
    let left = one_input_dump(|result| result["quality"]["resolution"] = json!("720p"));
    let right = one_input_dump(|_| {});
    let comparison = compare(&left, &right, &Exceptions::default()).unwrap();
    assert_eq!(comparison.differences.len(), 1);
    let difference = &comparison.differences[0];
    assert_eq!(difference.input, INPUT);
    assert_eq!(difference.path, "quality.resolution");
    assert_eq!(difference.left.as_ref(), Some(&json!("720p")));
    assert_eq!(difference.right.as_ref(), Some(&json!("1080p")));
    assert_eq!(
        comparison
            .mismatched_inputs()
            .into_iter()
            .collect::<Vec<_>>(),
        vec![INPUT]
    );
}

#[test]
fn documented_exception_covers_the_difference_it_matches() {
    let left = one_input_dump(|result| result["quality"]["resolution"] = json!("720p"));
    let right = one_input_dump(|_| {});
    let text = format!(
        "[[exception]]\ninput = {INPUT:?}\nfields = [\"quality.resolution\"]\nreason = \"known\"\n"
    );
    let exceptions = Exceptions::parse(&text).unwrap();
    let comparison = compare(&left, &right, &exceptions).unwrap();
    assert!(comparison.differences.is_empty());
    assert_eq!(comparison.excepted.len(), 1);
    assert_eq!(comparison.excepted[0].reason, "known");
    assert!(comparison.stale.is_empty());
}

#[test]
fn exception_for_another_field_leaves_the_difference_and_goes_stale() {
    let left = one_input_dump(|result| result["quality"]["resolution"] = json!("720p"));
    let right = one_input_dump(|_| {});
    let text =
        format!("[[exception]]\ninput = {INPUT:?}\nfields = [\"year\"]\nreason = \"known\"\n");
    let exceptions = Exceptions::parse(&text).unwrap();
    let comparison = compare(&left, &right, &exceptions).unwrap();
    assert_eq!(comparison.differences.len(), 1);
    assert!(comparison.excepted.is_empty());
    assert_eq!(comparison.stale.len(), 1);
}

#[test]
fn floats_compare_within_tolerance() {
    let left = one_input_dump(|result| result["confidence"] = json!(1.000_000_000_1));
    let right = one_input_dump(|_| {});
    assert!(
        compare(&left, &right, &Exceptions::default())
            .unwrap()
            .differences
            .is_empty()
    );

    let left = one_input_dump(|result| result["confidence"] = json!(1.001));
    let comparison = compare(&left, &right, &Exceptions::default()).unwrap();
    assert_eq!(comparison.differences.len(), 1);
    assert_eq!(comparison.differences[0].path, "confidence");
}

#[test]
fn nested_paths_and_array_items_are_reported() {
    let left = one_input_dump(|result| {
        result["episodes"] = json!([1, 2]);
        result["field_confidence"]["title"] = json!(0.4);
    });
    let right = one_input_dump(|result| {
        result["episodes"] = json!([1, 3, 4]);
        result["field_confidence"]["title"] = json!(0.5);
    });
    let comparison = compare(&left, &right, &Exceptions::default()).unwrap();
    let paths: Vec<&str> = comparison
        .differences
        .iter()
        .map(|difference| difference.path.as_str())
        .collect();
    assert_eq!(
        paths,
        vec!["episodes[1]", "episodes[2]", "field_confidence.title"]
    );
}

#[test]
fn exceptions_require_a_reason() {
    let missing_reason = Exceptions::parse(&format!(
        "[[exception]]\ninput = {INPUT:?}\nreason = \"\"\n"
    ));
    assert!(missing_reason.is_err());
    let empty_input = Exceptions::parse("[[exception]]\ninput = \"\"\nreason = \"known\"\n");
    assert!(empty_input.is_err());
}

#[test]
fn parse_inputs_requires_an_array_of_strings() {
    assert_eq!(
        parse_inputs("[\"a.mkv\", \"b.mkv\"]").unwrap(),
        vec!["a.mkv".to_owned(), "b.mkv".to_owned()]
    );
    assert!(parse_inputs("{\"cases\": []}").is_err());
}

#[test]
fn a_missing_input_is_an_error() {
    let left = dump(&[INPUT.to_owned()]).unwrap();
    let right = dump(&["Other.mkv".to_owned()]).unwrap();
    let error = compare(&left, &right, &Exceptions::default()).unwrap_err();
    assert!(error.to_string().contains("missing input"));
}

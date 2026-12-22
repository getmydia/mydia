//! `serde_json` as the workspace builds it.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

/// Without `float_roundtrip` a stored float can come back one unit in the
/// last place off, so an event or progress value would differ from the one
/// that was written (and from what Elixir answers).
#[test]
fn stored_floats_are_read_exactly() {
    for text in ["9.876896650443745", "0.1", "33.333333333333336"] {
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(value.as_f64(), text.parse().ok());
        assert_eq!(value.to_string(), text);
    }
}

//! `Mydia.Downloads.Priority`: the five-tier download priority taxonomy
//! `Queue` passes to the adapters.
//!
//! `ClientSelection.add_torrent_to_client_with_input/4` sends
//! `Priority.default/0` when the caller supplied no priority; each adapter
//! resolves the atom through its `priority_profile`, falling back to its own
//! default mapping.

/// Every priority atom, ordered lowest to highest (`Priority.all/0`).
pub const ALL: [&str; 5] = ["verylow", "low", "normal", "high", "veryhigh"];

/// `Priority.default/0`: `:normal`.
#[must_use]
pub const fn default() -> &'static str {
    "normal"
}

/// `Priority.valid?/1`.
#[must_use]
pub fn valid(value: &str) -> bool {
    ALL.contains(&value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_valid_match_elixir() {
        assert_eq!(default(), "normal");
        assert!(valid("normal"));
        assert!(valid("veryhigh"));
        assert!(!valid("turbo"));
    }
}

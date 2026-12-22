//! Port of `Mydia.Media.ContentRating`: maps content rating strings to minimum viewer ages.
//!
//! Ratings arrive as free text from whichever region the metadata provider reported.
//! Unrecognized strings return `None` (treated as unrated, failing closed under age limits).

/// Threshold ladder offered to admins in ascending age order (`ContentRating.thresholds/0`).
pub const THRESHOLDS: [(&str, i32); 6] = [
    ("All ages", 0),
    ("7+", 7),
    ("12+", 12),
    ("14+", 14),
    ("16+", 16),
    ("18+", 18),
];

/// Returns the minimum viewer age for a rating string, or `None` if unrecognized
/// (`ContentRating.min_age/1`).
pub fn min_age(rating: Option<&str>) -> Option<i32> {
    let raw = rating?;
    let normalized = raw.trim().to_uppercase();
    if normalized.is_empty() {
        return None;
    }
    match normalized.as_str() {
        // US film, Motion Picture Association
        "G" | "TV-Y" | "TV-G" | "U" => Some(0),
        "TV-Y7" => Some(7),
        "PG" | "TV-PG" => Some(8),
        "12" | "12A" | "PG12" | "PG-12" => Some(12),
        "PG-13" | "13+" => Some(13),
        "TV-14" => Some(14),
        "15" | "R15+" | "R-15" | "MA15+" | "M" => Some(15),
        "16+" => Some(16),
        "R" | "TV-MA" | "17+" => Some(17),
        "NC-17" | "18" | "R18" | "18+" | "R18+" | "R-18" => Some(18),
        other => numeric_age(other),
    }
}

/// European numeric certifications ("6", "16"); values outside 0..=21 are rejected
/// so years or IDs are never mistaken for ages.
fn numeric_age(value: &str) -> Option<i32> {
    let age = value.parse::<i32>().ok()?;
    (0..=21).contains(&age).then_some(age)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_standard_us_uk_and_regional_ratings() {
        assert_eq!(min_age(Some("G")), Some(0));
        assert_eq!(min_age(Some("pg-13")), Some(13));
        assert_eq!(min_age(Some("  tv-ma ")), Some(17));
        assert_eq!(min_age(Some("NC-17")), Some(18));
        assert_eq!(min_age(Some("12A")), Some(12));
        assert_eq!(min_age(Some("MA15+")), Some(15));
        assert_eq!(min_age(Some("R-18")), Some(18));
        assert_eq!(min_age(Some("PG12")), Some(12));
    }

    #[test]
    fn parses_bounded_numeric_ages_only() {
        assert_eq!(min_age(Some("0")), Some(0));
        assert_eq!(min_age(Some("6")), Some(6));
        assert_eq!(min_age(Some("21")), Some(21));
        assert_eq!(min_age(Some("22")), None);
        assert_eq!(min_age(Some("-1")), None);
        assert_eq!(min_age(Some("2020")), None);
    }

    #[test]
    fn unrecognized_or_empty_returns_none() {
        assert_eq!(min_age(None), None);
        assert_eq!(min_age(Some("")), None);
        assert_eq!(min_age(Some("   ")), None);
        assert_eq!(min_age(Some("NR")), None);
        assert_eq!(min_age(Some("Unrated")), None);
    }
}

//! `Mydia.Library.ExtraClassifier` and `SampleDetector.sample_by_duration?/2`:
//! which of a movie's files are versions and which are bonus content.

use std::collections::HashMap;

use uuid::Uuid;

/// A file is an extra below this fraction of the reference duration.
const RATIO: f64 = 0.5;
/// The invariant rescues the longest file only above this fraction.
const RESCUE_FLOOR: f64 = 0.30;

/// One classification decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Version,
    Extra,
}

/// A file to classify: its id and `metadata.duration` (seconds).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClassifiedFile {
    pub id: Uuid,
    pub duration: Option<f64>,
}

impl ClassifiedFile {
    fn duration(&self) -> Option<f64> {
        self.duration.filter(|d| *d > 0.0)
    }
}

/// `SampleDetector.sample_by_duration?(duration, expected_type: :movie)`.
pub fn sample_by_duration_movie(duration: Option<f64>) -> bool {
    match duration {
        None => false,
        Some(d) if d <= 0.0 => true,
        Some(d) => d < 600.0,
    }
}

/// `ExtraClassifier.classify/3`: `runtime_minutes` is the movie's
/// `metadata.runtime`. Files without a duration are left out.
pub fn classify(
    runtime_minutes: Option<i64>,
    files: &[ClassifiedFile],
    rescue: bool,
) -> HashMap<Uuid, Decision> {
    let eligible: Vec<(Uuid, f64)> = files
        .iter()
        .filter_map(|f| f.duration().map(|d| (f.id, d)))
        .collect();
    if eligible.is_empty() {
        return HashMap::new();
    }
    #[expect(clippy::cast_precision_loss, reason = "runtimes are minutes")]
    let (reference, from_runtime) = match runtime_minutes.filter(|r| *r > 0) {
        Some(r) => (Some(r as f64 * 60.0), true),
        None if eligible.len() == 1 => (None, false),
        None => (eligible.iter().map(|(_, d)| *d).reduce(f64::max), false),
    };
    let mut decisions: HashMap<Uuid, Decision> = eligible
        .iter()
        .map(|&(id, d)| {
            let extra = match reference {
                None => sample_by_duration_movie(Some(d)),
                Some(r) => d < RATIO * r,
            };
            (
                id,
                if extra {
                    Decision::Extra
                } else {
                    Decision::Version
                },
            )
        })
        .collect();
    if rescue
        && from_runtime
        && !decisions.values().any(|d| *d == Decision::Version)
        && let Some(reference) = reference
    {
        // Enum.max_by keeps the first maximum.
        let mut longest = eligible[0];
        for &(id, d) in &eligible[1..] {
            if d > longest.1 {
                longest = (id, d);
            }
        }
        if longest.1 >= RESCUE_FLOOR * reference {
            decisions.insert(longest.0, Decision::Version);
        }
    }
    decisions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(n: u128, d: Option<f64>) -> ClassifiedFile {
        ClassifiedFile {
            id: Uuid::from_u128(n),
            duration: d,
        }
    }

    #[test]
    fn short_files_against_the_runtime_are_extras() {
        let d = classify(
            Some(120),
            &[f(1, Some(7200.0)), f(2, Some(600.0)), f(3, None)],
            true,
        );
        assert_eq!(d[&Uuid::from_u128(1)], Decision::Version);
        assert_eq!(d[&Uuid::from_u128(2)], Decision::Extra);
        assert!(!d.contains_key(&Uuid::from_u128(3)));
    }

    #[test]
    fn the_longest_plausible_file_is_rescued() {
        // Runtime says 120 min, the only file is 40 min (0.33): rescued.
        let d = classify(Some(120), &[f(1, Some(2400.0)), f(2, Some(300.0))], true);
        assert_eq!(d[&Uuid::from_u128(1)], Decision::Version);
        assert_eq!(d[&Uuid::from_u128(2)], Decision::Extra);
        // Not without rescue, nor for a clip under the floor.
        let d = classify(Some(120), &[f(1, Some(2400.0))], false);
        assert_eq!(d[&Uuid::from_u128(1)], Decision::Extra);
        let d = classify(Some(120), &[f(1, Some(180.0))], true);
        assert_eq!(d[&Uuid::from_u128(1)], Decision::Extra);
    }

    #[test]
    fn siblings_and_the_floor_stand_in_for_a_runtime() {
        let d = classify(None, &[f(1, Some(6000.0)), f(2, Some(1000.0))], true);
        assert_eq!(d[&Uuid::from_u128(1)], Decision::Version);
        assert_eq!(d[&Uuid::from_u128(2)], Decision::Extra);
        let d = classify(None, &[f(1, Some(500.0))], true);
        assert_eq!(d[&Uuid::from_u128(1)], Decision::Extra);
        let d = classify(Some(0), &[f(1, Some(700.0))], true);
        assert_eq!(d[&Uuid::from_u128(1)], Decision::Version);
        assert!(classify(Some(90), &[f(1, Some(0.0))], true).is_empty());
    }
}

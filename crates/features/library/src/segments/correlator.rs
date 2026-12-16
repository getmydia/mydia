//! Port of `Mydia.Library.SegmentDetection.Correlator`: the longest run of
//! near-identical audio between two fingerprint streams, found by seeding on
//! the top 16 bits of each hash and verifying the best-voted offsets with a
//! Hamming tolerance. Pure.

use std::collections::HashMap;

/// Bits that may differ for two frames to count as the same audio.
const HAMMING_TOLERANCE: u32 = 6;
/// Consecutive non-matching frames a run may bridge.
const GAP_TOLERANCE: usize = 3;
/// Offsets verified per pairing.
const CANDIDATE_OFFSETS: usize = 5;

/// A verified run, positioned in the first stream; `a[i]` aligns with
/// `b[i - offset]`. `end_frame` is inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    pub start_frame: usize,
    pub end_frame: usize,
    pub offset: i64,
    pub length: usize,
}

/// The longest verified run of at least `min_frames` matching frames
/// (`best_match/3`), or `None`.
#[must_use]
pub fn best_match(a: &[u32], b: &[u32], min_frames: usize) -> Option<Match> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let mut index: HashMap<u32, Vec<usize>> = HashMap::new();
    for (position, hash) in b.iter().enumerate() {
        index.entry(hash >> 16).or_default().push(position);
    }
    let mut votes: HashMap<i64, usize> = HashMap::new();
    for (i, hash) in a.iter().enumerate() {
        if let Some(positions) = index.get(&(hash >> 16)) {
            for &j in positions {
                *votes.entry(to_i64(i) - to_i64(j)).or_insert(0) += 1;
            }
        }
    }
    // Highest votes first; ties by offset so the choice is deterministic
    // (Elixir's tie order is its map's iteration order).
    let mut ranked: Vec<(i64, usize)> = votes.into_iter().collect();
    ranked.sort_by(|x, y| y.1.cmp(&x.1).then(x.0.cmp(&y.0)));

    let mut best: Option<Match> = None;
    for (offset, _) in ranked.into_iter().take(CANDIDATE_OFFSETS) {
        if let Some(found) = verify_offset(a, b, offset)
            && found.length >= min_frames
            && best.is_none_or(|b| found.length > b.length)
        {
            best = Some(found);
        }
    }
    best
}

fn to_i64(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

#[derive(Default)]
struct Run {
    best: Option<Match>,
    start: Option<usize>,
    last: usize,
    gap: usize,
}

impl Run {
    fn close(&mut self, offset: i64) {
        if let Some(start) = self.start {
            let m = Match {
                start_frame: start,
                end_frame: self.last,
                offset,
                length: self.last - start + 1,
            };
            if self.best.is_none_or(|b| m.length > b.length) {
                self.best = Some(m);
            }
        }
    }
}

fn verify_offset(a: &[u32], b: &[u32], offset: i64) -> Option<Match> {
    let mut run = Run::default();
    for (i, &x) in a.iter().enumerate() {
        let j = to_i64(i) - offset;
        let matched = usize::try_from(j)
            .ok()
            .and_then(|j| b.get(j))
            .is_some_and(|&y| similar(x, y));
        if matched {
            run.start.get_or_insert(i);
            run.last = i;
            run.gap = 0;
        } else if run.start.is_some() {
            if run.gap + 1 > GAP_TOLERANCE {
                run.close(offset);
                run.start = None;
                run.gap = 0;
            } else {
                run.gap += 1;
            }
        }
    }
    run.close(offset);
    run.best
}

fn similar(x: u32, y: u32) -> bool {
    (x ^ y).count_ones() <= HAMMING_TOLERANCE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(seed: u32, n: usize) -> Vec<u32> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x
            })
            .collect()
    }

    #[test]
    fn finds_a_shared_run_at_its_offset() {
        let theme = noise(7, 200);
        let mut a = noise(1, 50);
        a.extend(&theme);
        a.extend(noise(2, 30));
        let mut b = noise(3, 120);
        b.extend(theme.iter().map(|h| h ^ 0b101)); // a few flipped bits
        b.extend(noise(4, 10));
        let m = best_match(&a, &b, 100).expect("match");
        assert_eq!(m.start_frame, 50);
        assert_eq!(m.end_frame, 249);
        assert_eq!(m.length, 200);
        assert_eq!(m.offset, 50 - 120);
    }

    #[test]
    fn short_runs_and_empty_streams_do_not_match() {
        let theme = noise(9, 40);
        let mut a = noise(1, 10);
        a.extend(&theme);
        let mut b = noise(2, 10);
        b.extend(&theme);
        assert!(best_match(&a, &b, 41).is_none());
        assert!(best_match(&a, &b, 40).is_some());
        assert!(best_match(&[], &b, 1).is_none());
        assert!(best_match(&a, &[], 1).is_none());
    }

    #[test]
    fn gaps_up_to_three_frames_are_bridged() {
        let theme = noise(5, 60);
        let mut b = theme.clone();
        for k in [20, 21, 22] {
            b[k] = !b[k];
        }
        let m = best_match(&theme, &b, 1).expect("match");
        assert_eq!(m.length, 60);
        for k in [30, 31, 32, 33] {
            b[k] = !b[k];
        }
        let m = best_match(&theme, &b, 1).expect("match");
        assert_eq!((m.start_frame, m.end_frame), (0, 29));
    }
}

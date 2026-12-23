//! Whether two engines found the same releases.

use crate::release::Release;

/// The releases of each side that the other lacks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diff {
    pub only_left: Vec<Release>,
    pub only_right: Vec<Release>,
}

/// The same title, and the same info hash or a size within 1%. A title alone
/// is enough only when neither side has a hash or a size.
#[must_use]
pub fn same(a: &Release, b: &Release) -> bool {
    normalize(&a.title) == normalize(&b.title) && same_content(a, b)
}

fn same_content(a: &Release, b: &Release) -> bool {
    let same_hash = matches!((&a.info_hash, &b.info_hash), (Some(a), Some(b)) if a == b);
    let same_size = matches!((a.size, b.size), (Some(a), Some(b))
        if u128::from(a.abs_diff(b)) * 100 <= u128::from(a.max(b)));
    let only_titles = [a, b]
        .iter()
        .all(|release| release.info_hash.is_none() && release.size.is_none());
    same_hash || same_size || only_titles
}

fn normalize(title: &str) -> String {
    title
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_owned()
}

/// Pairs as many releases as can be paired one to one, whatever their order,
/// and gives those left over.
#[must_use]
pub fn diff(left: &[Release], right: &[Release]) -> Diff {
    let mut pairs = Pairs {
        candidates: left
            .iter()
            .map(|a| (0..right.len()).filter(|&b| same(a, &right[b])).collect())
            .collect(),
        partner: vec![None; right.len()],
    };
    let mut only_left = Vec::new();
    for (index, release) in left.iter().enumerate() {
        if !pairs.place(index, &mut vec![false; right.len()]) {
            only_left.push(release.clone());
        }
    }
    let unpaired = right.iter().zip(&pairs.partner);
    Diff {
        only_left,
        only_right: unpaired
            .filter(|(_, partner)| partner.is_none())
            .map(|(release, _)| release.clone())
            .collect(),
    }
}

struct Pairs {
    /// The right releases that each left one is the same as.
    candidates: Vec<Vec<usize>>,
    /// The left release that each right one is paired with.
    partner: Vec<Option<usize>>,
}

impl Pairs {
    /// Pairs a left release, moving others to another of their candidates when
    /// that makes room.
    fn place(&mut self, left: usize, tried: &mut [bool]) -> bool {
        for right in self.candidates[left].clone() {
            if std::mem::replace(&mut tried[right], true) {
                continue;
            }
            let free = match self.partner[right] {
                None => true,
                Some(other) => self.place(other, tried),
            };
            if free {
                self.partner[right] = Some(left);
                return true;
            }
        }
        false
    }
}

/// Releases both sides have, of all releases: 1 when the sides are alike, also
/// when both are empty.
#[must_use]
pub fn jaccard(left: &[Release], right: &[Release]) -> f64 {
    let matched = left.len() - diff(left, right).only_left.len();
    let all = left.len() + right.len() - matched;
    if all == 0 {
        return 1.0;
    }
    #[expect(clippy::cast_precision_loss, reason = "counts of search results")]
    let score = matched as f64 / all as f64;
    score
}

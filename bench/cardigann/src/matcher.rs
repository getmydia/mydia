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

/// Pairs releases one to one, and gives those left over.
#[must_use]
pub fn diff(left: &[Release], right: &[Release]) -> Diff {
    let mut only_right = right.to_vec();
    let mut only_left = Vec::new();
    for release in left {
        match only_right.iter().position(|other| same(release, other)) {
            Some(index) => {
                only_right.remove(index);
            }
            None => only_left.push(release.clone()),
        }
    }
    Diff {
        only_left,
        only_right,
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

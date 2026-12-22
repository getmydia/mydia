//! Elixir `Mydia.Library.FileRanking`: which of a movie's or an episode's
//! files plays when a caller names the item rather than a file.

use uuid::Uuid;

use crate::listing::resolution_pixels;

/// What a file is ranked on.
pub(crate) trait Ranked {
    fn resolution(&self) -> Option<&str>;
    fn bitrate(&self) -> Option<i64>;
    fn id(&self) -> Uuid;
}

/// `rank_key/1`: resolution, then bitrate, then id (an arbitrary but stable
/// final tiebreak).
fn key<F: Ranked>(file: &F) -> (u32, i64, Uuid) {
    (
        file.resolution().map_or(0, resolution_pixels),
        file.bitrate().unwrap_or(0),
        file.id(),
    )
}

/// `FileRanking.best/1`: the highest-quality file, `None` when there is none.
pub(crate) fn best<F: Ranked>(files: Vec<F>) -> Option<F> {
    files.into_iter().max_by_key(key)
}

/// Elixir `Collections.get_playable_items/3`'s `resolution_priority/1`: how
/// Play All ranks a stored resolution. Only those exact strings score above
/// zero (so `1080i`, `4k` and `8K` all tie at the bottom).
fn resolution_priority(resolution: Option<&str>) -> u8 {
    match resolution {
        Some("480p") => 1,
        Some("720p") => 2,
        Some("1080p") => 3,
        Some("2160p" | "4K") => 4,
        _ => 0,
    }
}

/// `Collections.get_best_file/1`: the first file with the highest
/// `resolution_priority` (Elixir's stable descending sort, then the head).
pub(crate) fn best_for_play_all<F: Ranked>(files: Vec<F>) -> Option<F> {
    let mut best: Option<F> = None;
    for file in files {
        let higher = best.as_ref().is_none_or(|current| {
            resolution_priority(file.resolution()) > resolution_priority(current.resolution())
        });
        if higher {
            best = Some(file);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    struct F(Option<&'static str>, Option<i64>, u128);

    impl Ranked for F {
        fn resolution(&self) -> Option<&str> {
            self.0
        }
        fn bitrate(&self) -> Option<i64> {
            self.1
        }
        fn id(&self) -> Uuid {
            Uuid::from_u128(self.2)
        }
    }

    #[test]
    fn resolution_priority_then_first_file() {
        let pick = |files: Vec<F>| best_for_play_all(files).map(|f| f.2);
        assert_eq!(
            pick(vec![F(Some("720p"), Some(9), 1), F(Some("1080p"), None, 2)]),
            Some(2)
        );
        assert_eq!(
            pick(vec![F(Some("1080i"), Some(9), 1), F(Some("720p"), None, 2)]),
            Some(2)
        );
        // `2160p` and `4K` tie at the top; the first stays.
        assert_eq!(
            pick(vec![F(Some("2160p"), None, 1), F(Some("4K"), None, 2)]),
            Some(1)
        );
        assert_eq!(
            pick(vec![F(None, None, 1), F(Some("480p"), None, 2)]),
            Some(2)
        );
        assert_eq!(pick(vec![]), None);
    }

    #[test]
    fn resolution_priority_matches_elixir_collections() {
        assert_eq!(resolution_priority(None), 0);
        assert_eq!(resolution_priority(Some("480p")), 1);
        assert_eq!(resolution_priority(Some("720p")), 2);
        assert_eq!(resolution_priority(Some("1080p")), 3);
        assert_eq!(resolution_priority(Some("2160p")), 4);
        assert_eq!(resolution_priority(Some("4K")), 4);
        assert_eq!(resolution_priority(Some("1080i")), 0);
        assert_eq!(resolution_priority(Some("4k")), 0);
        assert_eq!(resolution_priority(Some("8K")), 0);
        assert_eq!(resolution_priority(Some("weird")), 0);
    }

    #[test]
    fn resolution_then_bitrate_then_id() {
        let pick = |files: Vec<F>| best(files).map(|f| f.2);
        assert_eq!(
            pick(vec![F(Some("720p"), Some(9), 1), F(Some("4K"), None, 2)]),
            Some(2)
        );
        assert_eq!(
            pick(vec![
                F(Some("1080p"), Some(5), 1),
                F(Some("1080i"), Some(7), 2)
            ]),
            Some(2)
        );
        assert_eq!(pick(vec![F(None, None, 1), F(None, None, 2)]), Some(2));
        assert_eq!(pick(vec![]), None);
    }
}

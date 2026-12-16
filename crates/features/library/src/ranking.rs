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

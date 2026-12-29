//! The histogram behind every duration series of `GET /metrics`.

use std::time::Duration;

/// One series of a Prometheus histogram with `N` finite buckets, counted as
/// Elixir's Peep counts them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Histogram<const N: usize> {
    /// Samples in each finite bucket, not cumulative (the `le` prefix sums
    /// are the exporter's).
    pub buckets: [u64; N],
    /// Samples at or above the last finite bound (`+Inf`).
    pub overflow: u64,
    /// Sum of the samples, each rounded to a whole millisecond.
    pub sum_ms: u64,
    pub count: u64,
}

impl<const N: usize> Default for Histogram<N> {
    fn default() -> Self {
        Self {
            buckets: [0; N],
            overflow: 0,
            sum_ms: 0,
            count: 0,
        }
    }
}

impl<const N: usize> Histogram<N> {
    /// Adds one sample to the first bucket whose bound (in milliseconds) is
    /// strictly greater than it (`Peep.Buckets.Custom`), or to `overflow`.
    pub fn record(&mut self, bounds_ms: &[u64; N], sample: Duration) {
        let bucket = bounds_ms
            .iter()
            .position(|bound| sample < Duration::from_millis(*bound))
            .and_then(|index| self.buckets.get_mut(index))
            .unwrap_or(&mut self.overflow);
        *bucket = bucket.saturating_add(1);
        let rounded = sample
            .saturating_add(Duration::from_micros(500))
            .as_millis();
        self.sum_ms = self
            .sum_ms
            .saturating_add(u64::try_from(rounded).unwrap_or(u64::MAX));
        self.count = self.count.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bound_is_exclusive_and_the_sum_is_rounded() {
        let mut histogram = Histogram::<2>::default();
        for micros in [4_600, 5_000, 9_999, 10_000] {
            histogram.record(&[5, 10], Duration::from_micros(micros));
        }
        assert_eq!(histogram.buckets, [1, 2]);
        assert_eq!(histogram.overflow, 1);
        assert_eq!(histogram.sum_ms, 5 + 5 + 10 + 10);
        assert_eq!(histogram.count, 4);
    }
}

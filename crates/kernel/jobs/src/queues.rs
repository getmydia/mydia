//! The queues Elixir mydia runs, with their concurrency
//! (`config/config.exs:275-307` at 870a9ecb0). Several slot counts are
//! behaviour, not tuning (see the comments there): `imports`, `early_import`,
//! `client_removals` and `subsync` must stay at 1.

/// `(queue, concurrency)`, in Elixir's order.
pub const QUEUES: &[(&str, usize)] = &[
    ("critical", 10),
    ("default", 5),
    ("media", 3),
    ("search", 2),
    ("analysis", 2),
    ("segments", 1),
    ("notifications", 1),
    ("maintenance", 1),
    ("import_lists", 2),
    ("integrations", 2),
    ("plugins", 1),
    ("shelves", 2),
    ("imports", 1),
    ("subsync", 1),
    ("client_removals", 1),
    ("early_import", 1),
];

/// The concurrency of `queue`, if mydia runs it.
pub fn concurrency(queue: &str) -> Option<usize> {
    QUEUES.iter().find(|(q, _)| *q == queue).map(|(_, n)| *n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sixteen_queues_as_elixir() {
        assert_eq!(QUEUES.len(), 16);
        assert_eq!(QUEUES.iter().map(|(_, n)| n).sum::<usize>(), 36);
        assert_eq!(concurrency("critical"), Some(10));
        assert_eq!(concurrency("imports"), Some(1));
        assert_eq!(concurrency("nope"), None);
    }
}

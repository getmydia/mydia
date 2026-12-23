use mydia_cardigann_bench::matcher::{diff, jaccard, same};
use mydia_cardigann_bench::release::Release;

fn sized(title: &str, size: u64) -> Release {
    Release {
        title: title.to_owned(),
        size: Some(size),
        ..Release::default()
    }
}

fn hashed(title: &str, hash: &str) -> Release {
    Release {
        title: title.to_owned(),
        info_hash: Some(hash.to_owned()),
        ..Release::default()
    }
}

fn titled(title: &str) -> Release {
    Release {
        title: title.to_owned(),
        ..Release::default()
    }
}

#[test]
fn same_title_and_hash_match() {
    assert!(same(
        &hashed("Tin Meadow 2032 1080p", "abc"),
        &hashed("tin meadow 2032 1080p", "abc")
    ));
}

#[test]
fn same_title_and_size_within_1_percent_match() {
    let release = sized("Tin Meadow", 1_000_000);
    assert!(same(&release, &sized("Tin  Meadow", 1_009_000)));
    assert!(!same(&release, &sized("Tin Meadow", 1_020_000)));
}

#[test]
fn different_titles_never_match_even_with_the_same_hash() {
    assert!(!same(
        &hashed("Tin Meadow", "abc"),
        &hashed("Iron Meadow", "abc")
    ));
}

#[test]
fn case_and_surrounding_punctuation_do_not_matter() {
    assert!(same(
        &sized("  [Tin Meadow] - ", 5),
        &sized("tin meadow", 5)
    ));
}

#[test]
fn a_title_alone_matches_only_when_neither_side_says_more() {
    assert!(same(&titled("Tin Meadow"), &titled("Tin Meadow")));
    assert!(!same(&sized("Tin Meadow", 100), &titled("Tin Meadow")));
    assert!(!same(&titled("Tin Meadow"), &hashed("Tin Meadow", "abc")));
}

#[test]
fn a_hash_match_wins_over_a_differing_size() {
    let of_size = |size| Release {
        size: Some(size),
        ..hashed("Tin Meadow", "abc")
    };
    assert!(same(&of_size(1), &of_size(999)));
}

#[test]
fn jaccard_over_release_sets() {
    let a = ["A", "B", "C"].map(|title| sized(title, 1));
    let b = ["A", "B", "D"].map(|title| sized(title, 1));
    assert_eq!(jaccard(&a, &b), 0.5);
    assert_eq!(jaccard(&[], &[]), 1.0);
    assert_eq!(jaccard(&a, &[]), 0.0);
}

#[test]
fn matching_is_one_to_one_so_duplicates_do_not_inflate_the_score() {
    let twice = ["A", "A"].map(|title| sized(title, 1));
    assert_eq!(jaccard(&twice, &[sized("A", 1)]), 0.5);
}

#[test]
fn the_order_of_the_results_does_not_change_the_score() {
    let left = [100, 102].map(|size| sized("Tin Meadow", size * 1_000_000));
    let right = [101, 99].map(|size| sized("Tin Meadow", size * 1_000_000));
    let reversed = [right[1].clone(), right[0].clone()];
    assert_eq!(jaccard(&left, &right), 1.0);
    assert_eq!(jaccard(&left, &reversed), 1.0);
}

#[test]
fn diff_lists_the_unmatched_releases_of_each_side() {
    let a = ["A", "B"].map(|title| sized(title, 1));
    let b = ["A", "C"].map(|title| sized(title, 1));
    let diff = diff(&a, &b);
    assert_eq!(diff.only_left, [sized("B", 1)]);
    assert_eq!(diff.only_right, [sized("C", 1)]);
}

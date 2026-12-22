//! Elixir `Mydia.Library.Text`: title normalization, similarity and token
//! coverage, the measures the duplicate gates bind filenames with.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::is_combining_mark;

#[expect(
    clippy::expect_used,
    reason = "literal patterns are valid; covered by the tests below"
)]
static ROMAN: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (r"(?i)\bX\b", "10"),
        (r"(?i)\bIX\b", "9"),
        (r"(?i)\bVIII\b", "8"),
        (r"(?i)\bVII\b", "7"),
        (r"(?i)\bVI\b", "6"),
        (r"(?i)\bV\b", "5"),
        (r"(?i)\bIV\b", "4"),
        (r"(?i)\bIII\b", "3"),
        (r"(?i)\bII\b", "2"),
    ]
    .into_iter()
    .map(|(p, r)| (Regex::new(p).expect("static pattern"), r))
    .collect()
});

#[expect(clippy::expect_used, reason = "literal pattern is valid")]
static AMPERSAND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+&\s+").expect("static pattern"));
#[expect(clippy::expect_used, reason = "literal pattern is valid")]
static NON_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\w\s]").expect("static pattern"));
#[expect(clippy::expect_used, reason = "literal pattern is valid")]
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("static pattern"));
#[expect(clippy::expect_used, reason = "literal pattern is valid")]
static ARTICLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)^(the|a|an)\s+(.+)$").expect("static pattern"));

fn convert_roman_numerals(s: &str) -> String {
    ROMAN.iter().fold(s.to_owned(), |acc, (re, rep)| {
        re.replace_all(&acc, *rep).into_owned()
    })
}

/// NFD, then drop the combining marks (`\p{Mn}`): accents folded away.
fn fold_accents(s: &str) -> String {
    s.nfd().filter(|c| !is_combining_mark(*c)).collect()
}

fn normalize_articles(s: &str) -> String {
    match ARTICLE.captures(s) {
        Some(c) => format!("{} {}", &c[2], &c[1]),
        None => s.to_owned(),
    }
}

/// `normalize_title/1`: lowercase, Roman numerals II..X to digits, `&` to
/// `and`, accents folded, a leading article rotated to the end, punctuation
/// dropped, whitespace collapsed.
pub fn normalize_title(title: &str) -> String {
    let s = convert_roman_numerals(&title.to_lowercase());
    let s = AMPERSAND.replace_all(&s, " and ");
    let s = normalize_articles(&fold_accents(&s));
    let s = NON_WORD.replace_all(&s, "");
    SPACES.replace_all(&s, " ").trim().to_owned()
}

fn light_normalize(title: &str) -> String {
    let s = title.to_lowercase();
    let s = NON_WORD.replace_all(&s, "");
    SPACES.replace_all(&s, " ").trim().to_owned()
}

/// `title_similarity/2`: `0.0` when either side is empty, `1.0`/`0.8` for a
/// light-normalized match or containment, `1.0`/`0.9` for the same on the
/// full normalization, else the Jaro distance of the full normalizations.
pub fn title_similarity(a: &str, b: &str) -> f64 {
    let (l1, l2) = (light_normalize(a), light_normalize(b));
    if l1.is_empty() || l2.is_empty() {
        return 0.0;
    }
    if l1 == l2 {
        return 1.0;
    }
    if l1.contains(&l2) || l2.contains(&l1) {
        return 0.8;
    }
    let (n1, n2) = (normalize_title(a), normalize_title(b));
    if n1 == n2 {
        1.0
    } else if n1.contains(&n2) || n2.contains(&n1) {
        0.9
    } else {
        jaro(&n1, &n2)
    }
}

/// Elixir's `String.jaro_distance/2` (over characters): the shorter string
/// is matched into the longer one, as Elixir does.
pub fn jaro(a: &str, b: &str) -> f64 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let (a, b) = if a.len() < b.len() { (a, b) } else { (b, a) };
    let window = (a.len().max(b.len()) / 2).saturating_sub(1);
    let mut b_used = vec![false; b.len()];
    let mut a_matches = Vec::new();
    for (i, ca) in a.iter().enumerate() {
        let lo = i.saturating_sub(window);
        let hi = (i + window + 1).min(b.len());
        for j in lo..hi {
            if !b_used[j] && b[j] == *ca {
                b_used[j] = true;
                a_matches.push(*ca);
                break;
            }
        }
    }
    if a_matches.is_empty() {
        return 0.0;
    }
    let b_matches: Vec<char> = b
        .iter()
        .zip(&b_used)
        .filter(|(_, used)| **used)
        .map(|(c, _)| *c)
        .collect();
    let half_transpositions = a_matches
        .iter()
        .zip(&b_matches)
        .filter(|(x, y)| x != y)
        .count();
    #[expect(clippy::cast_precision_loss, reason = "title lengths are small")]
    let (m, t, la, lb) = (
        a_matches.len() as f64,
        (half_transpositions / 2) as f64,
        a.len() as f64,
        b.len() as f64,
    );
    (m / la + m / lb + (m - t) / m) / 3.0
}

fn expand_umlauts(s: &str) -> String {
    s.replace('ä', "ae")
        .replace('ö', "oe")
        .replace('ü', "ue")
        .replace('ß', "ss")
}

fn coverage_tokens(title: &str) -> HashSet<String> {
    let s = convert_roman_numerals(&title.to_lowercase());
    let s = AMPERSAND.replace_all(&s, " and ");
    let s = fold_accents(&expand_umlauts(&s));
    let s = NON_WORD.replace_all(&s, " ");
    s.split_whitespace()
        .filter(|t| t.chars().count() >= 2 && !matches!(*t, "the" | "a" | "an"))
        .map(str::to_owned)
        .collect()
}

/// `title_token_coverage/2`: the fraction of `library_title`'s significant
/// words found in `release_title` (one-directional on purpose).
pub fn title_token_coverage(library_title: &str, release_title: &str) -> f64 {
    let lib = coverage_tokens(library_title);
    let rel = coverage_tokens(release_title);
    if lib.is_empty() || rel.is_empty() {
        return 0.0;
    }
    #[expect(clippy::cast_precision_loss, reason = "token counts are small")]
    let ratio = lib.intersection(&rel).count() as f64 / lib.len() as f64;
    ratio
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_title_examples() {
        assert_eq!(normalize_title("The Matrix"), "matrix the");
        assert_eq!(normalize_title("Pokémon"), "pokemon");
        assert_eq!(normalize_title("Spider-Man II"), "spiderman 2");
        assert_eq!(normalize_title("Salt & Cedar"), "salt and cedar");
    }

    #[test]
    fn similarity_stages() {
        assert!((title_similarity("", "x") - 0.0).abs() < f64::EPSILON);
        assert!((title_similarity("From", "FROM") - 1.0).abs() < f64::EPSILON);
        assert!((title_similarity("Harbor Lights", "Harbor") - 0.8).abs() < f64::EPSILON);
        assert!((title_similarity("Pokémon", "Pokemon") - 1.0).abs() < f64::EPSILON);
        let vardo = title_similarity("Vardo", "Harbor Lights");
        assert!((vardo - 0.6103).abs() < 0.001, "{vardo}");
        assert!(title_similarity("Gag Reel", "Zephyr Station") < 0.5);
    }

    #[test]
    fn jaro_matches_elixir() {
        assert!((jaro("martha", "marhta") - 0.9444).abs() < 0.001);
        assert!((jaro("dixon", "dicksonx") - 0.7666).abs() < 0.001);
        assert!((jaro("same", "same") - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn token_coverage_is_one_directional() {
        assert!((title_token_coverage("Harbor Lights", "Vardo") - 0.0).abs() < f64::EPSILON);
        assert!(
            (title_token_coverage("The Ledger", "Ledger 2020 Extended") - 1.0).abs() < f64::EPSILON
        );
        assert!((title_token_coverage("Bäume", "Baeume") - 1.0).abs() < f64::EPSILON);
        assert!((title_token_coverage("Iron-Ridge Run", "Iron Ridge") - 2.0 / 3.0).abs() < 0.001);
    }
}

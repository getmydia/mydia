//! Title normalization, query cleanup, and match scoring primitives
//! (ports of `Mydia.Library.Text`, `Mydia.Library.MatchScoring`, and
//! `Mydia.Library.MetadataMatcher.normalize_search_query/1`).

use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::is_combining_mark;

const MATCH_STOPWORDS: &[&str] = &["a", "an", "the", "and", "or", "of"];

#[expect(clippy::expect_used, reason = "valid static regex literals")]
static QUERY_ID_TAGS: LazyLock<[Regex; 4]> = LazyLock::new(|| {
    [
        Regex::new(r"(?i)\{imdb-[^}]+\}").expect("imdb tag"),
        Regex::new(r"(?i)\[tvdbid-[^\]]+\]").expect("tvdbid tag"),
        Regex::new(r"(?i)\{tmdb-[^}]+\}").expect("tmdb tag"),
        Regex::new(r"(?i)\[tmdbid-[^\]]+\]").expect("tmdbid tag"),
    ]
});

#[expect(clippy::expect_used, reason = "valid static regex literals")]
static QUERY_ARTIFACTS: LazyLock<[Regex; 9]> = LazyLock::new(|| {
    [
        Regex::new(r"\(\d{4}\).*$").expect("paren year"),
        Regex::new(r"[._-]\d{4}[._-].*$").expect("sep year sep"),
        Regex::new(r"[._-]\d{4}$").expect("trailing year"),
        Regex::new(r"(?i)[._-](480p|720p|1080p|2160p|4k).*$").expect("resolution"),
        Regex::new(r"(?i)[._-](bluray|brrip|webrip|web-dl|webdl|hdtv|dvdrip).*$").expect("source"),
        Regex::new(r"(?i)[._-](x264|x265|h264|h265|hevc|xvid|divx|avc).*$").expect("codec"),
        Regex::new(r"-[A-Z0-9]+$").expect("release group"),
        Regex::new(r"[._+\-]+").expect("separators"),
        Regex::new(r"\s+").expect("whitespace"),
    ]
});

#[expect(clippy::expect_used, reason = "valid static regex literals")]
static ROMAN_REPLACEMENTS: LazyLock<[(&'static str, Regex); 9]> = LazyLock::new(|| {
    [
        ("10", Regex::new(r"(?i)\bX\b").expect("roman X")),
        ("9", Regex::new(r"(?i)\bIX\b").expect("roman IX")),
        ("8", Regex::new(r"(?i)\bVIII\b").expect("roman VIII")),
        ("7", Regex::new(r"(?i)\bVII\b").expect("roman VII")),
        ("6", Regex::new(r"(?i)\bVI\b").expect("roman VI")),
        ("5", Regex::new(r"(?i)\bV\b").expect("roman V")),
        ("4", Regex::new(r"(?i)\bIV\b").expect("roman IV")),
        ("3", Regex::new(r"(?i)\bIII\b").expect("roman III")),
        ("2", Regex::new(r"(?i)\bII\b").expect("roman II")),
    ]
});

#[expect(clippy::expect_used, reason = "valid static regex literals")]
static AMPERSAND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+&\s+").expect("ampersand regex"));
#[expect(clippy::expect_used, reason = "valid static regex literals")]
static LEADING_ARTICLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(the|a|an)\s+(.+)$").expect("article regex"));
#[expect(clippy::expect_used, reason = "valid static regex literals")]
static NON_WORD_OR_SPACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\w\s]").expect("non-word regex"));
#[expect(clippy::expect_used, reason = "valid static regex literals")]
static NON_ALNUM_RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").expect("non-alnum regex"));
#[expect(clippy::expect_used, reason = "valid static regex literals")]
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("spaces regex"));
#[expect(clippy::expect_used, reason = "valid static regex literals")]
static TITLE_YEAR_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.*?)\s*\((\d{4})\)\s*$").expect("title year suffix"));

/// `MetadataMatcher.normalize_search_query/1`: strips year suffixes, release tags,
/// ID annotations, and filename separators.
pub fn normalize_search_query(query: &str) -> String {
    let mut s = query.to_owned();
    for re in &*QUERY_ID_TAGS {
        s = re.replace_all(&s, "").into_owned();
    }
    for (i, re) in QUERY_ARTIFACTS.iter().enumerate() {
        let replacement = if i >= 7 { " " } else { "" };
        s = re.replace_all(&s, replacement).into_owned();
    }
    s.trim().to_owned()
}

fn convert_roman_numerals(input: &str) -> String {
    let mut acc = input.to_owned();
    for (num, re) in &*ROMAN_REPLACEMENTS {
        acc = re.replace_all(&acc, *num).into_owned();
    }
    acc
}

fn expand_umlauts(input: &str) -> String {
    input
        .replace('ä', "ae")
        .replace('ö', "oe")
        .replace('ü', "ue")
        .replace('ß', "ss")
}

fn nfkd_strip_marks(input: &str) -> String {
    input.nfkd().filter(|c| !is_combining_mark(*c)).collect()
}

fn light_normalize(title: &str) -> String {
    let lower = title.to_lowercase();
    let no_punct = NON_WORD_OR_SPACE.replace_all(&lower, "");
    SPACES.replace_all(&no_punct, " ").trim().to_owned()
}

/// `Mydia.Library.Text.normalize_title/1`.
pub fn normalize_title(title: &str) -> String {
    let lower = title.to_lowercase();
    let roman = convert_roman_numerals(&lower);
    let amp = AMPERSAND.replace_all(&roman, " and ");
    let folded = nfkd_strip_marks(&amp);
    let rotated = if let Some(caps) = LEADING_ARTICLE.captures(&folded) {
        format!("{} {}", &caps[2], &caps[1])
    } else {
        folded
    };
    let no_punct = NON_WORD_OR_SPACE.replace_all(&rotated, "");
    SPACES.replace_all(&no_punct, " ").trim().to_owned()
}

/// `Mydia.Library.Text.match_tokens/1`.
pub fn match_tokens(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let roman = convert_roman_numerals(&lower);
    let umlaut = expand_umlauts(&roman);
    let folded = nfkd_strip_marks(&umlaut);
    NON_ALNUM_RUN
        .split(&folded)
        .filter(|tok| !tok.is_empty() && !MATCH_STOPWORDS.contains(tok))
        .map(str::to_owned)
        .collect()
}

/// `Mydia.Library.Text.match_key/1`.
pub fn match_key(text: &str) -> String {
    match_tokens(text).concat()
}

/// Standard Jaro string distance over Unicode scalar values (Elixir `String.jaro_distance/2`).
#[expect(
    clippy::cast_precision_loss,
    reason = "title lengths are tiny, well within f64 precision"
)]
pub fn jaro_distance(left: &str, right: &str) -> f64 {
    let s1: Vec<char> = left.chars().collect();
    let s2: Vec<char> = right.chars().collect();
    let l1 = s1.len();
    let l2 = s2.len();
    if l1 == 0 && l2 == 0 {
        return 1.0;
    }
    if l1 == 0 || l2 == 0 {
        return 0.0;
    }

    let match_distance = (l1.max(l2) / 2).saturating_sub(1);
    let mut s1_matches = vec![false; l1];
    let mut s2_matches = vec![false; l2];
    let mut matches = 0usize;

    for (idx1, ch1) in s1.iter().enumerate() {
        let start = idx1.saturating_sub(match_distance);
        let end = (idx1 + match_distance + 1).min(l2);
        for (idx2, ch2) in s2.iter().enumerate().take(end).skip(start) {
            if !s2_matches[idx2] && ch1 == ch2 {
                s1_matches[idx1] = true;
                s2_matches[idx2] = true;
                matches += 1;
                break;
            }
        }
    }

    if matches == 0 {
        return 0.0;
    }

    let mut transpositions = 0usize;
    let mut cursor = 0usize;
    for idx1 in 0..l1 {
        if !s1_matches[idx1] {
            continue;
        }
        while !s2_matches[cursor] {
            cursor += 1;
        }
        if s1[idx1] != s2[cursor] {
            transpositions += 1;
        }
        cursor += 1;
    }

    let match_count = matches as f64;
    let half_transpositions = (transpositions / 2) as f64;
    (match_count / l1 as f64
        + match_count / l2 as f64
        + (match_count - half_transpositions) / match_count)
        / 3.0
}

/// `Mydia.Library.Text.title_similarity/2`.
pub fn title_similarity(title1: &str, title2: &str) -> f64 {
    let light1 = light_normalize(title1);
    let light2 = light_normalize(title2);
    if light1.is_empty() || light2.is_empty() {
        return 0.0;
    }
    if light1 == light2 {
        return 1.0;
    }
    if light1.contains(&light2) || light2.contains(&light1) {
        return 0.8;
    }
    let norm1 = normalize_title(title1);
    let norm2 = normalize_title(title2);
    if norm1 == norm2 {
        return 1.0;
    }
    if norm1.contains(&norm2) || norm2.contains(&norm1) {
        return 0.9;
    }
    jaro_distance(&norm1, &norm2)
}

/// `Mydia.Library.MatchScoring.popularity_score/1`.
pub fn popularity_score(popularity: Option<f64>) -> f64 {
    match popularity {
        Some(p) if p > 0.0 => (p.log10() / 3.0).min(1.0),
        _ => 0.0,
    }
}

/// `Mydia.Library.MatchScoring.exact_title_match?/2`.
pub fn exact_title_match(result_title: &str, search_title: &str) -> bool {
    normalize_title(result_title) == normalize_title(search_title)
}

/// `Mydia.Library.MatchScoring.title_derivative_penalty/2`.
#[expect(
    clippy::cast_precision_loss,
    reason = "title character counts fit in f64 without precision loss"
)]
pub fn title_derivative_penalty(result_title: &str, search_title: &str) -> f64 {
    let norm_result = result_title.to_lowercase();
    let norm_result = norm_result.trim();
    let norm_search = search_title.to_lowercase();
    let norm_search = norm_search.trim();
    if norm_result != norm_search && norm_result.contains(norm_search) {
        let search_len = norm_search.chars().count();
        let result_len = norm_result.chars().count();
        if result_len == 0 {
            return 0.0;
        }
        let extra_ratio = (result_len - search_len) as f64 / result_len as f64;
        -extra_ratio * 0.15
    } else {
        0.0
    }
}

/// `Mydia.Library.MatchScoring.year_match?/2`.
pub fn year_match(result_year: Option<i32>, parsed_year: Option<i32>) -> bool {
    match (result_year, parsed_year) {
        (Some(r), Some(p)) => (r - p).abs() <= 1,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

/// `Mydia.Library.MatchScoring.year_contradiction?/2`.
pub fn year_contradiction(result_year: Option<i32>, parsed_year: Option<i32>) -> bool {
    match (result_year, parsed_year) {
        (Some(r), Some(p)) => (r - p).abs() > 1,
        _ => false,
    }
}

/// `Mydia.Library.MatchScoring.split_title_year/1`: `"Passe-Partout (2019)"` -> `("Passe-Partout", Some(2019))`.
pub fn split_title_year(title: &str) -> (&str, Option<i32>) {
    if let Some(caps) = TITLE_YEAR_SUFFIX.captures(title)
        && let (Some(bare), Some(year)) = (caps.get(1), caps.get(2))
        && !bare.as_str().is_empty()
        && let Ok(y) = year.as_str().parse::<i32>()
    {
        return (bare.as_str(), Some(y));
    }
    (title, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_search_queries_as_elixir() {
        assert_eq!(
            normalize_search_query("The.Simpsons.1989-(71663)"),
            "The Simpsons"
        );
        assert_eq!(
            normalize_search_query("The+Simpsons+(1989)+{imdb-tt0096697}"),
            "The Simpsons"
        );
        assert_eq!(
            normalize_search_query("Movie.Name.2020.1080p.BluRay.x264-RARBG"),
            "Movie Name"
        );
    }

    #[test]
    fn normalizes_titles_and_match_keys() {
        assert_eq!(normalize_title("The Matrix"), "matrix the");
        assert_eq!(normalize_title("Pokémon"), "pokemon");
        assert_eq!(normalize_title("Spider-Man II"), "spiderman 2");
        assert_eq!(match_key("Salt & Cedar"), "saltcedar");
        assert_eq!(
            match_key("Moth-Man: Far From Shore"),
            match_key("Mothman Far From Shore")
        );
        assert_eq!(match_key("Bäume"), match_key("Baeume"));
    }

    #[test]
    fn splits_trailing_year_only_when_non_empty() {
        assert_eq!(
            split_title_year("Passe-Partout (2019)"),
            ("Passe-Partout", Some(2019))
        );
        assert_eq!(
            split_title_year("The Office (US)"),
            ("The Office (US)", None)
        );
        assert_eq!(split_title_year("(2019)"), ("(2019)", None));
    }

    #[test]
    fn title_similarity_and_jaro() {
        assert!((title_similarity("The Matrix", "Matrix, The") - 1.0).abs() < 1e-6);
        assert!((title_similarity("Breaking Bad", "Breaking Bad") - 1.0).abs() < 1e-6);
        assert!((title_similarity("Bluey", "Bluey Cookalongs") - 0.8).abs() < 1e-6);
        assert!(title_similarity("", "Matrix").abs() < 1e-6);
    }
}

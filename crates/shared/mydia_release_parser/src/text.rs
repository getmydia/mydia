#![expect(
    clippy::expect_used,
    reason = "static regular expressions are compile-time constants"
)]

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use regex::RegexBuilder;
use unicode_normalization::UnicodeNormalization;

static NON_WORD_SPACE_UNICODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\w\s]").expect("static pattern"));
static WHITESPACE_ASCII: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"\s+")
        .unicode(false)
        .build()
        .expect("static pattern")
});
static AMPERSAND_ASCII: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"\s+&\s+")
        .unicode(false)
        .build()
        .expect("static pattern")
});
static STRIP_MARKS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\p{Mn}+").expect("static pattern"));
static ARTICLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(the|a|an)[ \t\n\r\f\v]+(.+)$").expect("static pattern"));
static MATCH_SPLIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").expect("static pattern"));
static WHITESPACE_UNICODE_SPLIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").expect("static pattern"));

static ROMAN_REPLACEMENTS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (r"\bX\b", "10"),
        (r"\bIX\b", "9"),
        (r"\bVIII\b", "8"),
        (r"\bVII\b", "7"),
        (r"\bVI\b", "6"),
        (r"\bV\b", "5"),
        (r"\bIV\b", "4"),
        (r"\bIII\b", "3"),
        (r"\bII\b", "2"),
    ]
    .into_iter()
    .map(|(pattern, replacement)| {
        (
            RegexBuilder::new(pattern)
                .unicode(false)
                .case_insensitive(true)
                .build()
                .expect("static pattern"),
            replacement,
        )
    })
    .collect()
});

static MATCH_STOPWORDS: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| ["a", "an", "the", "and", "or", "of"].into_iter().collect());

static COVERAGE_STOPWORDS: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| ["the", "a", "an"].into_iter().collect());

pub fn normalize_title(title: &str) -> String {
    let lowered = title.to_lowercase();
    let roman = convert_roman_numerals(&lowered);
    let ampersand = AMPERSAND_ASCII.replace_all(&roman, " and ").into_owned();
    let nfd: String = ampersand.nfd().collect();
    let stripped = STRIP_MARKS.replace_all(&nfd, "").into_owned();
    let articles = normalize_articles(&stripped);
    let punct = NON_WORD_SPACE_UNICODE
        .replace_all(&articles, "")
        .into_owned();
    let collapsed = WHITESPACE_ASCII.replace_all(&punct, " ").into_owned();
    collapsed.trim().to_string()
}

pub fn title_similarity(title1: &str, title2: &str) -> f64 {
    let light1 = light_normalize(title1);
    let light2 = light_normalize(title2);

    if light1.is_empty() || light2.is_empty() {
        0.0
    } else if light1 == light2 {
        1.0
    } else if light1.contains(&light2) || light2.contains(&light1) {
        0.8
    } else {
        let norm1 = normalize_title(title1);
        let norm2 = normalize_title(title2);
        if norm1 == norm2 {
            1.0
        } else if norm1.contains(&norm2) || norm2.contains(&norm1) {
            0.9
        } else {
            jaro_distance(&norm1, &norm2)
        }
    }
}

pub fn title_token_coverage(library_title: &str, release_title: &str) -> f64 {
    let library_tokens = coverage_tokens(library_title);
    let release_tokens = coverage_tokens(release_title);
    if library_tokens.is_empty() || release_tokens.is_empty() {
        return 0.0;
    }
    let matched = library_tokens
        .iter()
        .filter(|token| release_tokens.contains(*token))
        .count();
    matched as f64 / library_tokens.len() as f64
}

pub fn match_tokens(text: &str) -> Vec<String> {
    let lowered = text.to_lowercase();
    let roman = convert_roman_numerals(&lowered);
    let umlauts = expand_umlauts(&roman);
    let nfd: String = umlauts.nfd().collect();
    let stripped = STRIP_MARKS.replace_all(&nfd, "").into_owned();
    MATCH_SPLIT
        .split(&stripped)
        .filter(|token| !token.is_empty())
        .filter(|token| !MATCH_STOPWORDS.contains(*token))
        .map(ToString::to_string)
        .collect()
}

pub fn match_key(text: &str) -> String {
    match_tokens(text).concat()
}

fn light_normalize(title: &str) -> String {
    let lowered = title.to_lowercase();
    let punct = NON_WORD_SPACE_UNICODE
        .replace_all(&lowered, "")
        .into_owned();
    let collapsed = WHITESPACE_ASCII.replace_all(&punct, " ").into_owned();
    collapsed.trim().to_string()
}

fn convert_roman_numerals(title: &str) -> String {
    let mut current = title.to_string();
    for (pattern, replacement) in ROMAN_REPLACEMENTS.iter() {
        current = pattern.replace_all(&current, *replacement).into_owned();
    }
    current
}

fn normalize_articles(title: &str) -> String {
    let Some(captures) = ARTICLE.captures(title) else {
        return title.to_string();
    };
    let (Some(article), Some(rest)) = (captures.get(1), captures.get(2)) else {
        return title.to_string();
    };
    format!("{} {}", rest.as_str(), article.as_str())
}

fn coverage_tokens(title: &str) -> HashSet<String> {
    let lowered = title.to_lowercase();
    let roman = convert_roman_numerals(&lowered);
    let ampersand = AMPERSAND_ASCII.replace_all(&roman, " and ").into_owned();
    let umlauts = expand_umlauts(&ampersand);
    let nfd: String = umlauts.nfd().collect();
    let stripped = STRIP_MARKS.replace_all(&nfd, "").into_owned();
    let spaced = NON_WORD_SPACE_UNICODE
        .replace_all(&stripped, " ")
        .into_owned();
    WHITESPACE_UNICODE_SPLIT
        .split(&spaced)
        .filter(|token| !token.is_empty())
        .filter(|token| token.chars().count() >= 2 && !COVERAGE_STOPWORDS.contains(*token))
        .map(ToString::to_string)
        .collect()
}

fn expand_umlauts(title: &str) -> String {
    title
        .replace('ä', "ae")
        .replace('ö', "oe")
        .replace('ü', "ue")
        .replace('ß', "ss")
}

fn jaro_distance(s1: &str, s2: &str) -> f64 {
    if s1 == s2 {
        return 1.0;
    }
    if s1.is_empty() || s2.is_empty() {
        return 0.0;
    }
    let a: Vec<char> = s1.chars().collect();
    let b: Vec<char> = s2.chars().collect();
    let max_len = a.len().max(b.len());
    let range = (max_len / 2).saturating_sub(1);

    let mut a_matched = vec![false; a.len()];
    let mut b_matched = vec![false; b.len()];
    let mut matches = 0usize;

    for (i, ch) in a.iter().enumerate() {
        let start = i.saturating_sub(range);
        let end = (i + range + 1).min(b.len());
        for j in start..end {
            if !b_matched[j] && b[j] == *ch {
                a_matched[i] = true;
                b_matched[j] = true;
                matches += 1;
                break;
            }
        }
    }

    if matches == 0 {
        return 0.0;
    }

    let a_matched_chars = a
        .iter()
        .enumerate()
        .filter(|(i, _)| a_matched[*i])
        .map(|(_, ch)| *ch);
    let b_matched_chars = b
        .iter()
        .enumerate()
        .filter(|(j, _)| b_matched[*j])
        .map(|(_, ch)| *ch);

    let mut mismatched = 0usize;
    for (x, y) in a_matched_chars.zip(b_matched_chars) {
        if x != y {
            mismatched += 1;
        }
    }
    let transpositions = mismatched as f64 / 2.0;
    let m = matches as f64;
    (m / a.len() as f64 + m / b.len() as f64 + (m - transpositions) / m) / 3.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jaro_matches_elixir_samples() {
        assert!((jaro_distance("DWAYNE", "DUANE") - 0.822_222_222_222_222_3).abs() < 1e-12);
        assert!((jaro_distance("MARTHA", "MARHTA") - 0.944_444_444_444_444_5).abs() < 1e-12);
        assert!((jaro_distance("CRATE", "TRACE") - 0.733_333_333_333_333_4).abs() < 1e-12);
        assert!((jaro_distance("Dixon", "Dicksonx") - 0.766_666_666_666_666_6).abs() < 1e-12);
        assert_eq!(jaro_distance("", ""), 1.0);
        assert_eq!(jaro_distance("", "a"), 0.0);
    }
}

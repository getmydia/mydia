//! `Mydia.Subtitles.Scoring`: ranks results against the file they are for.
//! Nothing is subtracted; unmatched factors score zero.
//!
//! The release-name comparison reads both names with a regex-based extractor
//! for `Mydia.Library.ReleaseParser`'s quality and release-group fields
//! (standardized vocabulary). The library's V3 parser (tokenizer, classifier,
//! resolver) is not ported yet, so unusual names can parse differently from
//! Elixir.

use std::sync::LazyLock;

use regex::Regex;

use crate::providers::{SearchParams, SearchResult};

/// A release description in the standardized vocabulary (`Scoring.Reference`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reference {
    pub release_group: Option<String>,
    pub resolution: Option<String>,
    pub source: Option<String>,
    pub codec: Option<String>,
    pub audio: Option<String>,
}

/// One scored dimension (`Scoring.Factor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Factor {
    pub key: &'static str,
    pub label: &'static str,
    pub detail: Option<String>,
    pub matched: bool,
    pub points: i64,
    pub max: i64,
}

#[allow(
    clippy::expect_used,
    reason = "static patterns, exercised by the unit tests"
)]
fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static pattern")
}

static SPLIT: LazyLock<Regex> = LazyLock::new(|| re(r"[\s._\[\]()]+"));
static RESOLUTION: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(\d{3,4}[pi]|4k|8k|uhd)$"));
static GROUP: LazyLock<Regex> = LazyLock::new(|| re(r"-([A-Za-z0-9]+)$"));
static EXTENSION: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)\.(mkv|mp4|m4v|avi|mov|wmv|ts|m2ts|webm|flv|mpg|mpeg|srt|ass|ssa|vtt|sub|zip)$")
});

/// `-DL`, `-Rip`, `-HD`, ... end compound tokens, not release groups.
const NOT_GROUPS: &[&str] = &[
    "dl", "rip", "hd", "ma", "x", "es", "hr", "ac3", "audio", "sub", "subs", "nvenc",
];

const AUDIO_TIERS: &[(&str, &str)] = &[
    (r"truehd[ .\-]?atmos|atmos[ .\-]?truehd", "TrueHD Atmos"),
    (r"dts[ .\-:]?x\b", "DTS:X"),
    (r"truehd", "TrueHD"),
    (
        r"dts[ .\-]?hd[ .\-]?ma|dts[ .\-]?ma\b|dtshd[ .\-]?ma",
        "DTS-HD MA",
    ),
    (r"dts[ .\-]?hd|dts[ .\-]?hr", "DTS-HD"),
    (r"\bflac", "FLAC"),
    (r"\bddp|\bdd\+|\be[ .\-]?ac[ .\-]?3", "DD+"),
    (r"\bdts", "DTS"),
    (r"\bac3|\bdd[ .]?\d|\bdd\b", "AC3"),
    (r"\baac", "AAC"),
    (r"\bopus", "Opus"),
    (r"\bvorbis", "Vorbis"),
    (r"\bmp3", "MP3"),
];

static AUDIO: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    AUDIO_TIERS
        .iter()
        .map(|(p, label)| (re(&format!("(?i){p}")), *label))
        .collect()
});

fn stem(name: &str) -> &str {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    match EXTENSION.find(base) {
        Some(m) => &base[..m.start()],
        None => base,
    }
}

/// Parses a release name (`ReleaseParser.parse(name, standardize: true)`,
/// the fields scoring reads).
// SIMPLIFIED(gql:SubtitleCandidate.score): the release name is read by this regex-based extractor (release group, resolution, source, codec, audio) instead of the V3 ReleaseParser's tokenizer/classifier/resolver, so names with non-standard placement or vocabulary can score differently. A full port swaps `parse` for the V3 ReleaseParser.
pub fn parse(name: &str) -> Reference {
    let stem = stem(name);
    let tokens: Vec<&str> = SPLIT.split(stem).filter(|t| !t.is_empty()).collect();
    let lower: Vec<String> = tokens.iter().map(|t| t.to_lowercase()).collect();
    let pieces: Vec<String> = lower
        .iter()
        .flat_map(|t| t.split('-').map(str::to_owned).collect::<Vec<_>>())
        .collect();

    let resolution = pieces
        .iter()
        .find(|t| RESOLUTION.is_match(t))
        .map(|t| canonical_resolution(t));

    let mut source = None;
    for (i, t) in lower.iter().enumerate() {
        let next = lower.get(i + 1).map(String::as_str);
        let found = match t.as_str() {
            "bluray" | "blu-ray" | "bd" | "bdrip" | "brrip" => Some("bluray"),
            "web" if next == Some("rip") => Some("webrip"),
            "webrip" | "web-rip" => Some("webrip"),
            "web-dl" | "webdl" | "web" => Some("web-dl"),
            "remux" => Some("remux"),
            "hdtv" => Some("hdtv"),
            "dvdrip" | "dvd" => Some("dvd"),
            _ => None,
        };
        if found.is_some() {
            source = found.map(str::to_owned);
            break;
        }
    }

    let mut codec = None;
    for (i, t) in pieces.iter().enumerate() {
        let next = pieces.get(i + 1).map(String::as_str);
        let found = match t.as_str() {
            "x264" | "h264" | "avc" => Some("h264"),
            "x265" | "h265" | "hevc" => Some("h265"),
            "h" | "x" if next == Some("264") => Some("h264"),
            "h" | "x" if next == Some("265") => Some("h265"),
            "xvid" => Some("xvid"),
            "divx" => Some("divx"),
            "vp9" => Some("vp9"),
            "av1" => Some("av1"),
            _ => None,
        };
        if found.is_some() {
            codec = found.map(str::to_owned);
            break;
        }
    }

    let audio = audio(stem);

    let release_group = GROUP
        .captures(stem)
        .map(|c| c[1].to_owned())
        .filter(|g| !NOT_GROUPS.contains(&g.to_lowercase().as_str()))
        .filter(|g| !RESOLUTION.is_match(g) && !g.chars().all(|c| c.is_ascii_digit()));

    Reference {
        release_group,
        resolution: resolution.and_then(|r| standardize_resolution(&r)),
        source: source.and_then(|s| standardize_source(&s)),
        codec: codec.and_then(|c| standardize_codec(&c)),
        audio,
    }
}

fn audio(stem: &str) -> Option<String> {
    static CHANNELS: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(\d)[ .]?(\d)\b"));
    let (_, label) = AUDIO.iter().find(|(re, _)| re.is_match(stem))?;
    let channels = AUDIO
        .iter()
        .find(|(_, l)| l == label)
        .and_then(|(re, _)| re.find(stem))
        .and_then(|m| {
            CHANNELS
                .captures(&stem[m.end()..])
                .filter(|c| c.get(0).is_some_and(|g| g.start() <= 1))
        })
        .map(|c| format!("{}.{}", &c[1], &c[2]));
    let canonical = match channels {
        Some(ch) => format!("{label} {ch}"),
        None => (*label).to_owned(),
    };
    Some(standardize_audio(&canonical))
}

fn canonical_resolution(value: &str) -> String {
    let down = value.to_lowercase();
    match down.as_str() {
        "4k" | "uhd" => "2160p".into(),
        "8k" => "4320p".into(),
        "1440p" => "1080p".into(),
        d if d.ends_with('i') => format!("{}p", &d[..d.len() - 1]),
        d => d.to_owned(),
    }
}

/// `QualityExtractor.standardize/1`'s resolution.
pub fn standardize_resolution(value: &str) -> Option<String> {
    let v = value.to_lowercase();
    Some(match v.as_str() {
        "2160p" | "4k" | "uhd" => "2160p (4K)".into(),
        "1080p" => "1080p (Full HD)".into(),
        "720p" => "720p (HD)".into(),
        "4320p" | "8k" => "4320p (8K)".into(),
        "576p" | "540p" | "480p" | "360p" => format!("{value} (SD)"),
        _ => value.to_owned(),
    })
}

fn standardize_source(value: &str) -> Option<String> {
    Some(
        match value.to_lowercase().as_str() {
            "bluray" | "bdrip" | "brrip" => "Blu-ray",
            "remux" => "Remux",
            "web-dl" => "WEB-DL",
            "webrip" | "web-rip" => "WEBRip",
            "web" => "WEB",
            "hdtv" => "HDTV",
            "dvd" | "dvdrip" => "DVD",
            _ => return Some(value.to_owned()),
        }
        .to_owned(),
    )
}

/// `QualityExtractor.standardize/1`'s codec.
pub fn standardize_codec(value: &str) -> Option<String> {
    static H265: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^[hx][\s.]?265$"));
    static H264: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^[hx][\s.]?264$"));
    let v = value.to_lowercase();
    Some(
        if H265.is_match(&v) || v == "hevc" {
            "H.265/HEVC"
        } else if H264.is_match(&v) || v == "avc" {
            "H.264/AVC"
        } else {
            match v.as_str() {
                "xvid" => "XviD",
                "divx" => "DivX",
                "vp9" => "VP9",
                "av1" => "AV1",
                "nvenc" => "NVENC",
                _ => return Some(value.to_owned()),
            }
        }
        .to_owned(),
    )
}

fn standardize_audio(value: &str) -> String {
    let v = value.to_lowercase();
    let channels = || {
        static NUM: LazyLock<Regex> = LazyLock::new(|| re(r"(\d+\.?\d*)"));
        let rest = v.strip_prefix("ac3 ").unwrap_or(&v);
        NUM.captures(rest).map(|c| c[1].to_owned())
    };
    let with = |base: &str| match channels() {
        Some(ch) => format!("{base} {ch}"),
        None => base.to_owned(),
    };
    if v.starts_with("dd+") {
        with("Dolby Digital Plus")
    } else if v.starts_with("ac3") {
        with("Dolby Digital")
    } else if v.starts_with("dts-hd ma") {
        "DTS-HD Master Audio".into()
    } else if v.starts_with("dts-hd") {
        "DTS-HD High Resolution Audio".into()
    } else if v.starts_with("dts:x") {
        "DTS:X".into()
    } else if v == "dts" || v.starts_with("dts ") {
        "DTS".into()
    } else if v.starts_with("truehd atmos") {
        with("Dolby TrueHD Atmos")
    } else if v.starts_with("truehd") {
        with("Dolby TrueHD")
    } else if v.starts_with("aac") {
        with("AAC")
    } else {
        value.to_owned()
    }
}

/// `build_reference/1`: the file's own name, with the analyzed resolution
/// and codec columns filling what the name lacks.
pub fn reference(display_name: &str, resolution: Option<&str>, codec: Option<&str>) -> Reference {
    let mut r = parse(display_name);
    if r.resolution.is_none() {
        r.resolution = resolution.and_then(standardize_resolution);
    }
    if r.codec.is_none() {
        r.codec = codec.and_then(standardize_codec);
    }
    r
}

const RELEASE_WEIGHTS: [(&str, &str, i64); 5] = [
    ("release_group", "Release group", 20),
    ("source", "Source", 12),
    ("resolution", "Resolution", 10),
    ("codec", "Codec", 5),
    ("audio", "Audio", 3),
];

fn field<'a>(r: &'a Reference, key: &str) -> Option<&'a str> {
    match key {
        "release_group" => r.release_group.as_deref(),
        "source" => r.source.as_deref(),
        "resolution" => r.resolution.as_deref(),
        "codec" => r.codec.as_deref(),
        _ => r.audio.as_deref(),
    }
}

/// `Scoring.score/3`: the total and the factors behind it.
pub fn score(
    result: &SearchResult,
    params: &SearchParams,
    reference: Option<&Reference>,
) -> (i64, Vec<Factor>) {
    let candidate = result
        .file_name
        .as_deref()
        .filter(|n| !n.is_empty())
        .map(parse);
    let mut factors: Vec<Factor> = RELEASE_WEIGHTS
        .iter()
        .map(|(key, label, weight)| {
            let r = reference.and_then(|r| field(r, key));
            let c = candidate.as_ref().and_then(|c| field(c, key));
            let matched =
                matches!((r, c), (Some(r), Some(c)) if r.to_lowercase() == c.to_lowercase());
            Factor {
                key,
                label,
                detail: r.map(str::to_owned),
                matched,
                points: if matched { *weight } else { 0 },
                max: *weight,
            }
        })
        .collect();
    let metadata = params.imdb_id.is_some() || params.tmdb_id.is_some() || params.tvdb_id.is_some();
    factors.push(Factor {
        key: "metadata_match",
        label: "Metadata id",
        detail: None,
        matched: metadata,
        points: if metadata { 50 } else { 0 },
        max: 50,
    });
    let hash = params.file_hash.is_some() && result.moviehash_match;
    factors.push(Factor {
        key: "hash_match",
        label: "Hash match",
        detail: None,
        matched: hash,
        points: if hash { 100 } else { 0 },
        max: 100,
    });
    #[allow(
        clippy::cast_possible_truncation,
        reason = "bounded by the provider scales"
    )]
    let rating = result
        .rating
        .map_or(0, |r| (r * 20.0 / 10.0).round() as i64);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "log10 of a count is small"
    )]
    let popularity = match result.download_count {
        Some(n) if n > 0 => ((n as f64).log10() * 10.0).round() as i64,
        _ => 0,
    };
    let total = factors.iter().map(|f| f.points).sum::<i64>() + rating + popularity;
    (total, factors)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test")]
    use super::*;
    use crate::providers::FileId;

    fn candidate(name: Option<&str>) -> SearchResult {
        SearchResult {
            file_id: FileId::Int(1),
            language: "en".into(),
            format: Some("srt".into()),
            subtitle_hash: "h".into(),
            file_name: name.map(str::to_owned),
            rating: None,
            download_count: None,
            hearing_impaired: false,
            moviehash_match: false,
            origin: None,
        }
    }

    fn metadata() -> SearchParams {
        SearchParams {
            imdb_id: Some("0133093".into()),
            ..SearchParams::default()
        }
    }

    fn points(result: &SearchResult, reference: &Reference, key: &str) -> i64 {
        let (_, factors) = score(result, &metadata(), Some(reference));
        factors.iter().find(|f| f.key == key).unwrap().points
    }

    #[test]
    fn parses_common_release_names() {
        let r = parse("The.Matrix.1999.1080p.BluRay.x264.DTS-HD.MA.5.1-AMIABLE.mkv");
        assert_eq!(r.release_group.as_deref(), Some("AMIABLE"));
        assert_eq!(r.resolution.as_deref(), Some("1080p (Full HD)"));
        assert_eq!(r.source.as_deref(), Some("Blu-ray"));
        assert_eq!(r.codec.as_deref(), Some("H.264/AVC"));
        assert_eq!(r.audio.as_deref(), Some("DTS-HD Master Audio"));

        let w = parse("Show.S01E02.2160p.WEB-DL.DDP5.1.H.265-NTb");
        assert_eq!(w.release_group.as_deref(), Some("NTb"));
        assert_eq!(w.source.as_deref(), Some("WEB-DL"));
        assert_eq!(w.codec.as_deref(), Some("H.265/HEVC"));
        assert_eq!(w.audio.as_deref(), Some("Dolby Digital Plus 5.1"));
        assert_eq!(w.resolution.as_deref(), Some("2160p (4K)"));

        let bare = parse("S01E03.mkv");
        assert_eq!(bare, Reference::default());
        let r = reference("S01E03.mkv", Some("720p"), Some("hevc"));
        assert_eq!(r.resolution.as_deref(), Some("720p (HD)"));
        assert_eq!(r.codec.as_deref(), Some("H.265/HEVC"));
    }

    #[test]
    fn identical_release_name_scores_full_release_block() {
        let reference = parse("The.Matrix.1999.1080p.BluRay.DTS.x264-AMIABLE.mkv");
        let result = candidate(Some("The.Matrix.1999.1080p.BluRay.DTS.x264-AMIABLE"));
        let (total, _) = score(&result, &metadata(), Some(&reference));
        assert_eq!(total, 100);
    }

    #[test]
    fn release_name_without_audio_totals_97() {
        let reference = parse("The.Matrix.1999.1080p.BluRay.x264-AMIABLE.mkv");
        let result = candidate(Some("The.Matrix.1999.1080p.BluRay.x264-AMIABLE"));
        let (total, factors) = score(&result, &metadata(), Some(&reference));
        assert_eq!(total, 97);
        let audio = factors.iter().find(|f| f.key == "audio").unwrap();
        assert_eq!(audio.points, 0);
        assert!(!audio.matched);
    }

    #[test]
    fn release_factors_use_elixir_weights() {
        let reference = parse("The.Matrix.1999.1080p.BluRay.DTS.x264-AMIABLE.mkv");
        let same = candidate(Some("The.Matrix.1999.1080p.BluRay.DTS.x264-AMIABLE"));
        assert_eq!(points(&same, &reference, "release_group"), 20);
        assert_eq!(points(&same, &reference, "source"), 12);
        assert_eq!(points(&same, &reference, "resolution"), 10);
        assert_eq!(points(&same, &reference, "codec"), 5);
        assert_eq!(points(&same, &reference, "audio"), 3);

        let differing = candidate(Some("The.Matrix.1999.720p.WEB-DL"));
        assert_eq!(points(&differing, &reference, "release_group"), 0);
        assert_eq!(points(&differing, &reference, "source"), 0);
        assert_eq!(points(&differing, &reference, "resolution"), 0);
        assert_eq!(points(&differing, &reference, "codec"), 0);

        let other_group = candidate(Some("The.Matrix.1999.1080p.BluRay.x264-SPARKS"));
        assert_eq!(points(&other_group, &reference, "release_group"), 0);
        assert_eq!(points(&other_group, &reference, "source"), 12);
        assert_eq!(points(&other_group, &reference, "resolution"), 10);
        assert_eq!(points(&other_group, &reference, "codec"), 5);
        assert_eq!(points(&other_group, &reference, "audio"), 0);

        let high_definition = parse("Show.S01E03.2160p.UHD.BluRay.x265.DTS-HD.MA.5.1-GROUP.mkv");
        let audio_match = candidate(Some("Show.S01E03.2160p.BluRay.x265.DTS-HD.MA.5.1-OTHER"));
        assert_eq!(points(&audio_match, &high_definition, "audio"), 3);
    }

    #[test]
    fn nil_on_both_sides_awards_zero_and_is_unmatched() {
        let reference = parse("Matrix (1999)");
        let (_, factors) = score(
            &candidate(Some("Matrix (1999)")),
            &metadata(),
            Some(&reference),
        );
        let group = factors.iter().find(|f| f.key == "release_group").unwrap();
        assert_eq!(group.points, 0);
        assert!(!group.matched);
    }

    #[test]
    fn reference_falls_back_to_analyzed_columns() {
        let ref_ = reference("S01E03.mkv", Some("1080p"), Some("H.264"));
        assert_eq!(ref_.resolution.as_deref(), Some("1080p (Full HD)"));
        assert_eq!(ref_.codec.as_deref(), Some("H.264/AVC"));
        assert_eq!(
            reference("S01E03.mkv", Some("4K"), None)
                .resolution
                .as_deref(),
            Some("2160p (4K)")
        );
        let named = reference(
            "The.Matrix.1999.1080p.BluRay.DTS.x264-AMIABLE.mkv",
            Some("720p"),
            None,
        );
        assert_eq!(named.resolution.as_deref(), Some("1080p (Full HD)"));
    }

    #[test]
    fn degenerate_inputs_score_release_block_zero() {
        let reference = parse("The.Matrix.1999.1080p.BluRay.DTS.x264-AMIABLE.mkv");
        let (no_name, _) = score(&candidate(None), &metadata(), Some(&reference));
        assert_eq!(no_name, 50);
        let (empty_name, _) = score(&candidate(Some("")), &metadata(), Some(&reference));
        assert_eq!(empty_name, 50);
        let (no_reference, _) = score(
            &candidate(Some("The.Matrix.1999.1080p.BluRay.DTS.x264-AMIABLE")),
            &metadata(),
            None,
        );
        assert_eq!(no_reference, 50);
    }

    #[test]
    fn hash_match_awards_100_only_when_search_has_a_hash() {
        let mut result = candidate(None);
        result.moviehash_match = true;
        let with_hash = SearchParams {
            file_hash: Some("abc".into()),
            ..SearchParams::default()
        };
        let (matched, _) = score(&result, &with_hash, None);
        let (unmatched, _) = score(&result, &SearchParams::default(), None);
        assert_eq!(matched, 100);
        assert_eq!(unmatched, 0);
    }

    #[test]
    fn rating_and_popularity_carry_their_weights() {
        let mut result = candidate(Some("The.Matrix.1999.1080p.BluRay.DTS.x264-AMIABLE"));
        result.rating = Some(8.0);
        result.download_count = Some(5000);
        let (total, _) = score(&result, &metadata(), None);
        assert_eq!(total, 50 + 16 + 37);
    }

    #[test]
    fn worked_example_candidates_rank_as_specified() {
        let reference = parse("The.Matrix.1999.1080p.BluRay.DTS.x264-AMIABLE.mkv");
        let totals: Vec<i64> = [
            "The.Matrix.1999.1080p.BluRay.DTS.x264-AMIABLE",
            "The.Matrix.1999.1080p.BluRay.DTS.x264-SPARKS",
            "The.Matrix.1999.720p.WEB-DL",
            "Matrix (1999)",
        ]
        .into_iter()
        .map(|name| score(&candidate(Some(name)), &metadata(), Some(&reference)).0)
        .collect();
        assert_eq!(totals, vec![100, 80, 50, 50]);
    }

    #[test]
    fn rating_and_popularity_round_like_elixir() {
        let mut result = candidate(Some("The.Matrix.1999.1080p.BluRay.x264-AMIABLE"));
        result.rating = Some(8.5);
        result.download_count = Some(1000);
        let reference = parse("The.Matrix.1999.1080p.BluRay.x264-AMIABLE.mkv");
        let (total, factors) = score(&result, &metadata(), Some(&reference));
        assert_eq!(total, 47 + 50 + 17 + 30);
        assert!(
            !factors
                .iter()
                .find(|f| f.key == "hash_match")
                .unwrap()
                .matched
        );
    }
}

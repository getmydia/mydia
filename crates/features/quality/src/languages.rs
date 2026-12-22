//! Audio-language vocabulary ported from Elixir for the upgrade comparator:
//!
//! * `Mydia.Metadata.LanguageCode`: `equivalents`, `canonical`, `known`, `matches`
//! * `Mydia.Media.AudioLanguagePolicy`: `AudioLanguagePolicy`
//! * `Mydia.Indexers.ReleaseLanguages`: `ReleaseLanguages`
//! * `Mydia.Upgrades.FileLanguages`: `FileLanguages`, `detect_file_languages`,
//!   `compare_languages`

use std::cmp::Ordering;
use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};

use crate::attrs::MediaFileInput;

/// ISO 639-1 to every 3-letter form naming the same language
/// (`LanguageCode.@equivalents`; `/T` first, then `/B`).
const EQUIVALENTS: &[(&str, &[&str])] = &[
    ("af", &["afr"]),
    ("am", &["amh"]),
    ("ar", &["ara"]),
    ("az", &["aze"]),
    ("be", &["bel"]),
    ("bg", &["bul"]),
    ("bn", &["ben"]),
    ("bs", &["bos"]),
    ("ca", &["cat"]),
    ("cs", &["ces", "cze"]),
    ("cy", &["cym", "wel"]),
    ("da", &["dan"]),
    ("de", &["deu", "ger"]),
    ("el", &["ell", "gre"]),
    ("en", &["eng"]),
    ("eo", &["epo"]),
    ("es", &["spa"]),
    ("et", &["est"]),
    ("eu", &["eus", "baq"]),
    ("fa", &["fas", "per"]),
    ("fi", &["fin"]),
    ("fr", &["fra", "fre"]),
    ("ga", &["gle"]),
    ("gl", &["glg"]),
    ("gu", &["guj"]),
    ("ha", &["hau"]),
    ("he", &["heb"]),
    ("hi", &["hin"]),
    ("hr", &["hrv"]),
    ("hu", &["hun"]),
    ("hy", &["hye", "arm"]),
    ("id", &["ind"]),
    ("ig", &["ibo"]),
    ("is", &["isl", "ice"]),
    ("it", &["ita"]),
    ("ja", &["jpn"]),
    ("ka", &["kat", "geo"]),
    ("kk", &["kaz"]),
    ("km", &["khm"]),
    ("kn", &["kan"]),
    ("ko", &["kor"]),
    ("la", &["lat"]),
    ("lo", &["lao"]),
    ("lt", &["lit"]),
    ("lv", &["lav"]),
    ("mi", &["mri", "mao"]),
    ("mk", &["mkd", "mac"]),
    ("ml", &["mal"]),
    ("mn", &["mon"]),
    ("mr", &["mar"]),
    ("ms", &["msa", "may"]),
    ("my", &["mya", "bur"]),
    ("ne", &["nep"]),
    ("nl", &["nld", "dut"]),
    ("no", &["nor"]),
    ("pa", &["pan"]),
    ("pl", &["pol"]),
    ("pt", &["por"]),
    ("ro", &["ron", "rum"]),
    ("ru", &["rus"]),
    ("si", &["sin"]),
    ("sk", &["slk", "slo"]),
    ("sl", &["slv"]),
    ("sq", &["sqi", "alb"]),
    ("sr", &["srp"]),
    ("sv", &["swe"]),
    ("sw", &["swa"]),
    ("ta", &["tam"]),
    ("te", &["tel"]),
    ("th", &["tha"]),
    ("tl", &["tgl"]),
    ("tr", &["tur"]),
    ("uk", &["ukr"]),
    ("ur", &["urd"]),
    ("uz", &["uzb"]),
    ("vi", &["vie"]),
    ("xh", &["xho"]),
    ("yi", &["yid"]),
    ("yo", &["yor"]),
    ("zh", &["zho", "chi"]),
    ("zu", &["zul"]),
];

/// Every code naming the same language as `code`, itself included,
/// lowercased and without a region suffix (`LanguageCode.equivalents/1`).
/// Blank and `und` name no language.
pub fn equivalents(code: &str) -> Vec<String> {
    let lower = code.trim().to_lowercase();
    let primary = lower.split(['-', '_']).next().unwrap_or_default();
    if primary.is_empty() || primary == "und" {
        return Vec::new();
    }
    let two = EQUIVALENTS
        .iter()
        .find(|(two, threes)| *two == primary || threes.contains(&primary));
    match two {
        Some((two, threes)) => std::iter::once(*two)
            .chain(threes.iter().copied())
            .map(str::to_owned)
            .collect(),
        None => vec![primary.to_owned()],
    }
}

/// `LanguageCode.equivalents/1` over an optional tag (`None`/blank gives `[]`).
pub fn equivalents_opt(code: Option<&str>) -> Vec<String> {
    code.map_or_else(Vec::new, equivalents)
}

/// The single code the rest of the app compares languages by
/// (`LanguageCode.canonical/1`): the ISO 639-1 form when known, the lowercased
/// tag when unknown, and `None` for blank or `und`.
pub fn canonical(code: Option<&str>) -> Option<String> {
    equivalents_opt(code).into_iter().next()
}

/// Whether `code` names a language in the equivalence table
/// (`LanguageCode.known?/1`).
pub fn known(code: &str) -> bool {
    equivalents(code).len() >= 2
}

/// Whether two language tags name the same language (`LanguageCode.matches?/2`).
pub fn matches(a: Option<&str>, b: Option<&str>) -> bool {
    let left = equivalents_opt(a);
    let right = equivalents_opt(b);
    left.iter().any(|code| right.contains(code))
}

/// Where an item's audio-language policy came from
/// (`AudioLanguagePolicy.source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanguagePolicySource {
    /// The media item's own `download_audio_language` override.
    Show,
    /// The server's `downloads.audio_language` default.
    Server,
}

/// The ordered audio languages a media item's releases are ranked against
/// (`Mydia.Media.AudioLanguagePolicy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioLanguagePolicy {
    pub languages: Vec<String>,
    pub source: LanguagePolicySource,
    pub original_language: Option<String>,
}

impl AudioLanguagePolicy {
    /// Builds a policy from a raw preference list, resolving `"original"`
    /// against `original_language` and reducing every code to canonical form
    /// (`AudioLanguagePolicy.new/3`).
    pub fn new<I, S>(
        languages: I,
        source: LanguagePolicySource,
        original_language: Option<&str>,
    ) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let original = canonical(original_language);
        let mut resolved: Vec<String> = Vec::new();
        for language in languages {
            let language = language.as_ref();
            let resolved_code = if language == "original" {
                original.clone()
            } else {
                canonical(Some(language))
            };
            if let Some(code) = resolved_code
                && !resolved.contains(&code)
            {
                resolved.push(code);
            }
        }
        Self {
            languages: resolved,
            source,
            original_language: original,
        }
    }

    /// The ordered list one download audio choice stands for
    /// (`AudioLanguagePolicy.expand/1`). `"original"` is just the original; a
    /// language prefers that dub and falls back to the original.
    pub fn expand(choice: Option<&str>) -> Vec<String> {
        match choice {
            None => Vec::new(),
            Some("original") => vec!["original".to_owned()],
            Some(choice) => vec![choice.to_owned(), "original".to_owned()],
        }
    }

    /// Position of the best preferred language in `languages`; lower is better
    /// (`AudioLanguagePolicy.rank/2`).
    pub fn rank(&self, languages: &[String]) -> usize {
        if self.languages.is_empty() {
            return 0;
        }
        self.languages
            .iter()
            .position(|preferred| languages.contains(preferred))
            .unwrap_or(self.languages.len())
    }

    /// How many preferred languages `languages` carries
    /// (`AudioLanguagePolicy.matches/2`).
    pub fn matches(&self, languages: &[String]) -> usize {
        self.languages
            .iter()
            .filter(|preferred| languages.contains(preferred))
            .count()
    }
}

/// What a release title claims about its audio languages
/// (`Mydia.Indexers.ReleaseLanguages`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReleaseLanguages {
    pub languages: Vec<String>,
    pub assumed: bool,
}

#[derive(Clone, Copy)]
enum TokenLanguage {
    Original,
    Code(&'static str),
}

struct TokenDef {
    patterns: &'static [&'static str],
    languages: &'static [TokenLanguage],
}

const SUBTITLE_MARKERS: &[&str] = &[
    r"(?:eng(?:lish)?|multi|m|e)[ ._-]?subs?",
    r"vostfr",
    r"subfrench",
    r"subbed",
    r"hardsubs?",
    r"softsubs?",
];

const TOKEN_DEFS: &[TokenDef] = &[
    TokenDef {
        patterns: &[r"dual[ ._-]?audio", r"dual"],
        languages: &[TokenLanguage::Original, TokenLanguage::Code("en")],
    },
    TokenDef {
        patterns: &[r"multi[ ._-]?audio", r"multi"],
        languages: &[TokenLanguage::Original],
    },
    TokenDef {
        patterns: &[r"eng(?:lish)?[ ._-]?dub(?:bed)?", r"english", r"eng"],
        languages: &[TokenLanguage::Code("en")],
    },
    TokenDef {
        patterns: &[r"japanese", r"jpn"],
        languages: &[TokenLanguage::Code("ja")],
    },
    TokenDef {
        patterns: &[r"italian", r"ita"],
        languages: &[TokenLanguage::Code("it")],
    },
    TokenDef {
        patterns: &[r"spanish", r"latino", r"castellano", r"esp"],
        languages: &[TokenLanguage::Code("es")],
    },
    TokenDef {
        patterns: &[r"truefrench", r"french", r"vff", r"vfq", r"vf2", r"vfi"],
        languages: &[TokenLanguage::Code("fr")],
    },
    TokenDef {
        patterns: &[r"german", r"ger", r"deu"],
        languages: &[TokenLanguage::Code("de")],
    },
    TokenDef {
        patterns: &[r"russian", r"rus"],
        languages: &[TokenLanguage::Code("ru")],
    },
    TokenDef {
        patterns: &[r"korean", r"kor"],
        languages: &[TokenLanguage::Code("ko")],
    },
    TokenDef {
        patterns: &[r"chinese", r"chi"],
        languages: &[TokenLanguage::Code("zh")],
    },
    TokenDef {
        patterns: &[r"hindi"],
        languages: &[TokenLanguage::Code("hi")],
    },
    TokenDef {
        patterns: &[r"portuguese", r"por"],
        languages: &[TokenLanguage::Code("pt")],
    },
    TokenDef {
        patterns: &[r"polish", r"pl[ ._-]?dub(?:bing)?", r"pl", r"lektor"],
        languages: &[TokenLanguage::Code("pl")],
    },
];

const COMBO_SOURCE: &str = r"\[((?:[a-z]{2,3}\+)+[a-z]{2,3})\]";

struct CompiledReleasePatterns {
    subtitles: Vec<Regex>,
    tokens: Vec<(Vec<Regex>, &'static [TokenLanguage])>,
    combo: Option<Regex>,
}

static COMPILED_RELEASE: LazyLock<CompiledReleasePatterns> = LazyLock::new(|| {
    let compile = |source: &str| {
        RegexBuilder::new(source)
            .case_insensitive(true)
            .unicode(true)
            .build()
            .ok()
    };
    CompiledReleasePatterns {
        subtitles: SUBTITLE_MARKERS
            .iter()
            .filter_map(|source| compile(source))
            .collect(),
        tokens: TOKEN_DEFS
            .iter()
            .map(|def| {
                (
                    def.patterns.iter().filter_map(|p| compile(p)).collect(),
                    def.languages,
                )
            })
            .collect(),
        combo: compile(COMBO_SOURCE),
    }
});

fn boundary_ok(text: &str, m: &regex::Match<'_>) -> bool {
    let before_ok = text[..m.start()]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_alphanumeric());
    let after_ok = text[m.end()..]
        .chars()
        .next()
        .is_none_or(|c| !c.is_alphanumeric());
    before_ok && after_ok
}

fn bounded_match(re: &Regex, text: &str) -> bool {
    re.find_iter(text).any(|m| boundary_ok(text, &m))
}

fn replace_bounded(re: &Regex, text: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for m in re.find_iter(text) {
        if boundary_ok(text, &m) {
            out.push_str(&text[last..m.start()]);
            out.push_str(replacement);
            last = m.end();
        }
    }
    out.push_str(&text[last..]);
    out
}

impl ReleaseLanguages {
    /// Detects the audio languages `title` claims
    /// (`ReleaseLanguages.detect/2`). A title with no audio token is assumed to
    /// carry only the original language, with `assumed = true`.
    pub fn detect(title: Option<&str>, original_language: Option<&str>) -> Self {
        let original = canonical(original_language);
        let Some(title) = title else {
            return Self::assumed(original);
        };
        let compiled = &*COMPILED_RELEASE;

        let mut cleaned = title.to_owned();
        for pattern in &compiled.subtitles {
            cleaned = replace_bounded(pattern, &cleaned, " ");
        }

        let mut matched_any_token = false;
        let mut languages: Vec<String> = Vec::new();
        for (patterns, token_languages) in &compiled.tokens {
            if !patterns
                .iter()
                .any(|pattern| bounded_match(pattern, &cleaned))
            {
                continue;
            }
            matched_any_token = true;
            for token_language in *token_languages {
                match token_language {
                    TokenLanguage::Original => {
                        if let Some(original) = &original {
                            languages.push(original.clone());
                        }
                    }
                    TokenLanguage::Code(code) => {
                        if let Some(canonical) = canonical(Some(code)) {
                            languages.push(canonical);
                        }
                    }
                }
            }
        }

        let combo_languages = combo_languages(&cleaned, compiled.combo.as_ref());

        if !matched_any_token && combo_languages.is_empty() {
            return Self::assumed(original);
        }

        languages.extend(combo_languages);
        languages.sort();
        languages.dedup();
        Self {
            languages,
            assumed: false,
        }
    }

    fn assumed(original: Option<String>) -> Self {
        Self {
            languages: original.into_iter().collect(),
            assumed: true,
        }
    }
}

fn combo_languages(title: &str, combo: Option<&Regex>) -> Vec<String> {
    let Some(combo) = combo else {
        return Vec::new();
    };
    let mut languages = Vec::new();
    for captures in combo.captures_iter(title) {
        let Some(group) = captures.get(1) else {
            continue;
        };
        for code in group.as_str().split('+') {
            if known(code)
                && let Some(canonical) = canonical(Some(code))
                && !languages.contains(&canonical)
            {
                languages.push(canonical);
            }
        }
    }
    languages
}

/// The sorted canonical audio languages a file on disk carries
/// (`FileLanguages.detect/1`): `Known` when at least one audio stream has a
/// recognized language tag, `Unknown` otherwise.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum FileLanguages {
    Known(Vec<String>),
    #[default]
    Unknown,
}

impl FileLanguages {
    /// A plain list for metadata (`FileLanguages.to_list/1`): the languages,
    /// or `[]` when unknown.
    pub fn to_list(&self) -> Vec<String> {
        match self {
            Self::Known(languages) => languages.clone(),
            Self::Unknown => Vec::new(),
        }
    }
}

/// `FileLanguages.detect/1` over [`MediaFileInput::audio_languages`] (the
/// ffprobe tags of the file's audio streams). `und` and untagged streams
/// contribute nothing.
pub fn detect_file_languages(file: &MediaFileInput) -> FileLanguages {
    let mut languages: Vec<String> = file
        .audio_languages
        .iter()
        .filter_map(|tag| canonical(Some(tag)))
        .collect();
    languages.sort();
    languages.dedup();
    if languages.is_empty() {
        FileLanguages::Unknown
    } else {
        FileLanguages::Known(languages)
    }
}

/// Outcome of comparing a candidate's languages with the current file's
/// (`FileLanguages.compare/3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanguageComparison {
    Better,
    Worse,
    Equal,
}

/// How `candidate` compares with `current` under `policy`
/// (`FileLanguages.compare/3`): `Better` when its rank is lower, `Worse` when
/// higher, and `Equal` when ranks tie, either side is unknown, or there is no
/// preference to rank by.
pub fn compare_languages(
    policy: Option<&AudioLanguagePolicy>,
    current: &FileLanguages,
    candidate: &FileLanguages,
) -> LanguageComparison {
    let (Some(policy), FileLanguages::Known(current), FileLanguages::Known(candidate)) =
        (policy, current, candidate)
    else {
        return LanguageComparison::Equal;
    };
    if policy.languages.is_empty() {
        return LanguageComparison::Equal;
    }
    let current_rank = policy.rank(current);
    let candidate_rank = policy.rank(candidate);
    match candidate_rank.cmp(&current_rank) {
        Ordering::Less => LanguageComparison::Better,
        Ordering::Greater => LanguageComparison::Worse,
        Ordering::Equal => LanguageComparison::Equal,
    }
}

/// Whether known `languages` carry none of `policy`'s languages
/// (`FileLanguages.none_preferred?/2`).
pub fn none_preferred(policy: Option<&AudioLanguagePolicy>, languages: &FileLanguages) -> bool {
    let (Some(policy), FileLanguages::Known(languages)) = (policy, languages) else {
        return false;
    };
    if policy.languages.is_empty() {
        return false;
    }
    policy.rank(languages) == policy.languages.len()
}

/// Whether a file's languages leave it short of `policy`
/// (`FileLanguages.gap?/2`). A show's own list is a request, so a file without
/// its first language has a gap; the server default is a floor, so a file has
/// a gap only when it carries none of the listed languages.
pub fn gap(policy: Option<&AudioLanguagePolicy>, languages: &FileLanguages) -> bool {
    let FileLanguages::Known(languages) = languages else {
        return false;
    };
    let Some(policy) = policy else {
        return false;
    };
    if policy.languages.is_empty() {
        return false;
    }
    match policy.source {
        LanguagePolicySource::Show => policy.rank(languages) > 0,
        LanguagePolicySource::Server => policy.rank(languages) == policy.languages.len(),
    }
}

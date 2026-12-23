//! `Mydia.Metadata.LanguageCode`'s TVDB half: configured BCP 47 / ISO 639-1
//! tags to the ISO 639-2/T codes TVDB keys its translations by.

/// ISO 639-1 to TVDB's 639-2/T, for the languages the metadata config offers.
const TVDB_CODES: &[(&str, &str)] = &[
    ("en", "eng"),
    ("es", "spa"),
    ("fr", "fra"),
    ("de", "deu"),
    ("it", "ita"),
    ("pt", "por"),
    ("ja", "jpn"),
    ("zh", "zho"),
    ("ko", "kor"),
    ("ru", "rus"),
];

fn primary(code: &str) -> String {
    code.to_lowercase()
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// `LanguageCode.to_tvdb_code/1`: `en-US` is `eng`; unknown is `None`.
pub fn to_tvdb_code(code: &str) -> Option<&'static str> {
    let primary = primary(code);
    TVDB_CODES
        .iter()
        .find(|(two, _)| *two == primary)
        .map(|(_, three)| *three)
}

/// `LanguageCode.tvdb_candidates/1`: the 3-letter and 2-letter forms to try,
/// since TVDB uses both (`pt-BR` is `["por", "pt"]`).
pub fn tvdb_candidates(code: Option<&str>) -> Vec<String> {
    let Some(code) = code else {
        return Vec::new();
    };
    let primary = primary(code);
    let mut out: Vec<String> = Vec::new();
    for candidate in [to_tvdb_code(code).map(str::to_owned), Some(primary)]
        .into_iter()
        .flatten()
    {
        if !candidate.is_empty() && !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

/// `tvdb_preferred_codes/2`: the configured language, then the show's
/// original language, then English.
pub fn tvdb_preferred(language: &str, original_language: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for code in tvdb_candidates(Some(language))
        .into_iter()
        .chain(tvdb_candidates(original_language))
        .chain(std::iter::once("eng".to_owned()))
    {
        if !out.contains(&code) {
            out.push(code);
        }
    }
    out
}

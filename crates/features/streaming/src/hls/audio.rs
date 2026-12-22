//! Which audio stream a playback uses (`Mydia.Streaming.AudioTrackSelector`).
//!
//! Selection keys on language, never on a track index. Order of decisions:
//!
//! 1. `prefer_default` returns the container's default-flagged stream, if
//!    any (commentary included: the operator asked for the container's
//!    choice verbatim).
//! 2. Commentary tracks are set aside (kept only when nothing else exists).
//! 3. Each preference is tried in order; the first with a matching track
//!    wins. Ties within a language break toward the default flag, then the
//!    most channels, then the earliest index.
//! 4. Otherwise the default-flagged stream, otherwise the first audio stream.
//!
//! The literal `original` in a list needs the item's original language,
//! which callers resolve beforehand (the `MediaPreferences` hook returns
//! lists with it already expanded), so it is skipped here as Elixir does
//! without an `:original_language`.

use mydia_library::files::{PlayableFile, StreamInfo, StreamKind};

/// ISO 639-1 to every 3-letter form naming the same language
/// (`LanguageCode.@equivalents`; /T first, then /B).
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
pub(crate) fn equivalents(code: &str) -> Vec<String> {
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

/// `LanguageCode.matches?/2`: blank or missing never matches.
pub(crate) fn matches(wanted: &str, tag: Option<&str>) -> bool {
    let Some(tag) = tag else { return false };
    let left = equivalents(wanted);
    let right = equivalents(tag);
    left.iter().any(|l| right.contains(l))
}

fn is_default(stream: &StreamInfo) -> bool {
    stream.is_default == Some(true)
}

fn index_of(stream: &StreamInfo) -> i64 {
    stream.index.unwrap_or(0)
}

/// The first non-empty list of show, device and configured preferences
/// (`resolve_preferences/1`): an empty list means no opinion.
fn resolve<'a>(
    show: Option<&'a [String]>,
    device: Option<&'a [String]>,
    config: &'a [String],
) -> &'a [String] {
    [show, device, Some(config)]
        .into_iter()
        .flatten()
        .find(|list| !list.is_empty())
        .unwrap_or(&[])
}

/// The container index (`-map 0:<index>`) of the audio stream to use, or
/// `None` when the file has no analysed audio stream (callers then leave
/// ffmpeg's implicit selection alone).
///
/// Preference sources, strongest first: the viewer's per-show list, the
/// device's list, the operator's `config_default`.
pub fn select(
    file: &PlayableFile,
    show_pref: Option<&[String]>,
    device: Option<&[String]>,
    config_default: &[String],
    prefer_default: bool,
) -> Option<usize> {
    let mut audio: Vec<&StreamInfo> = file
        .streams
        .as_deref()?
        .iter()
        .filter(|s| s.kind == Some(StreamKind::Audio))
        .collect();
    audio.sort_by_key(|s| index_of(s));
    if audio.is_empty() {
        return None;
    }
    let chosen = choose(
        &audio,
        resolve(show_pref, device, config_default),
        prefer_default,
    );
    usize::try_from(chosen.index?).ok()
}

fn choose<'a>(
    audio: &[&'a StreamInfo],
    preferences: &[String],
    prefer_default: bool,
) -> &'a StreamInfo {
    if prefer_default && let Some(stream) = audio.iter().find(|s| is_default(s)) {
        return stream;
    }
    let rest: Vec<&StreamInfo> = audio
        .iter()
        .copied()
        .filter(|s| s.is_commentary != Some(true))
        .collect();
    let candidates = if rest.is_empty() {
        audio.to_vec()
    } else {
        rest
    };
    let wanted = preferences
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty() && *p != "original");
    for code in wanted {
        let best = candidates
            .iter()
            .copied()
            .filter(|s| matches(code, s.language.as_deref()))
            .min_by_key(|s| (!is_default(s), -s.channels.unwrap_or(0), index_of(s)));
        if let Some(best) = best {
            return best;
        }
    }
    candidates
        .iter()
        .copied()
        .find(|s| is_default(s))
        .or_else(|| candidates.first().copied())
        .unwrap_or(audio[0])
}

/// `AudioTrackSelector.configured/0`: the operator's
/// `streaming.audio_language` and `streaming.prefer_default_audio_track`.
pub fn configured(config: &mydia_config::Config) -> (Vec<String>, bool) {
    use serde_json::Value;
    let languages = match config.typed(&crate::settings::AUDIO_LANGUAGE) {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    };
    let prefer_default =
        config.typed(&crate::settings::PREFER_DEFAULT_AUDIO_TRACK) == Some(Value::Bool(true));
    (languages, prefer_default)
}

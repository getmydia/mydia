#![expect(
    clippy::expect_used,
    reason = "embedded vocabulary data is validated by the build and tests"
)]

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::Deserialize;

use crate::candidate::Label;
use crate::vocabulary_entry::VocabularyEntry;

const SOURCE_FILES: [&str; 8] = [
    "codecs.exs",
    "sources.exs",
    "hdr.exs",
    "audio.exs",
    "languages.exs",
    "streaming_services.exs",
    "release_groups.exs",
    "revisions.exs",
];

#[derive(Deserialize)]
struct RawEntry {
    label: String,
    aliases: Vec<String>,
    canonical: String,
    confidence: f64,
    title_zone_bonus: f64,
    metadata_zone_bonus: f64,
    uppercase_only: bool,
}

fn label_from_name(name: &str) -> Label {
    match name {
        "codec" => Label::Codec,
        "source" => Label::Source,
        "hdr" => Label::Hdr,
        "audio" => Label::Audio,
        "language" => Label::Language,
        "streaming_service" => Label::StreamingService,
        "release_group" => Label::ReleaseGroup,
        "proper" => Label::Proper,
        "repack" => Label::Repack,
        "title_candidate" => Label::TitleCandidate,
        "year" => Label::Year,
        "resolution" => Label::Resolution,
        "episode_marker" => Label::EpisodeMarker,
        "season_marker" => Label::SeasonMarker,
        "container" => Label::Container,
        _ => Label::TitleCandidate,
    }
}

static ENTRIES: LazyLock<Vec<VocabularyEntry>> = LazyLock::new(|| {
    let raw: Vec<RawEntry> =
        serde_json::from_str(include_str!("../data/vocabulary.json")).expect("valid vocabulary");
    raw.into_iter()
        .map(|e| VocabularyEntry {
            label: label_from_name(&e.label),
            aliases: e.aliases,
            canonical: e.canonical,
            confidence: e.confidence,
            title_zone_bonus: e.title_zone_bonus,
            metadata_zone_bonus: e.metadata_zone_bonus,
            uppercase_only: e.uppercase_only,
        })
        .collect()
});

static INDEX: LazyLock<HashMap<String, Vec<usize>>> = LazyLock::new(|| {
    let mut index: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, entry) in ENTRIES.iter().enumerate() {
        let mut keys: Vec<String> = entry
            .aliases
            .iter()
            .map(|alias| alias.to_lowercase())
            .collect();
        keys.sort();
        keys.dedup();
        for key in keys {
            index.entry(key).or_default().push(idx);
        }
    }
    index
});

pub fn all() -> &'static [VocabularyEntry] {
    ENTRIES.as_slice()
}

pub fn lookup(token_value: &str) -> Vec<&'static VocabularyEntry> {
    let key = token_value.to_lowercase();
    let Some(indices) = INDEX.get(&key) else {
        return Vec::new();
    };
    if indices.is_empty() {
        return Vec::new();
    }
    let capitals = token_value.to_uppercase() == token_value;
    indices
        .iter()
        .map(|&idx| &ENTRIES[idx])
        .filter(|entry| capitals || !entry.uppercase_only)
        .collect()
}

pub fn source_files() -> Vec<String> {
    SOURCE_FILES.iter().map(|f| (*f).to_string()).collect()
}

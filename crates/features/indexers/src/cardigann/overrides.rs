//! Patches for known bugs in upstream Cardigann/Prowlarr definitions
//! (`Mydia.Indexers.CardigannOverrides`).
//!
//! Patches apply while a definition is parsed, before the YAML becomes a
//! [`super::ParsedDefinition`], keyed by the definition's `id` verbatim.

use serde_yaml::{Mapping, Value as Yaml};

/// One registered patch and the issue it addresses.
#[derive(Debug, Clone, Copy)]
pub struct Override {
    pub description: &'static str,
    pub issue_url: Option<&'static str>,
    pub added_date: &'static str,
    pub patch: fn(&mut Mapping),
}

/// Every registered override, keyed by indexer id
/// (`CardigannOverrides.@overrides`).
pub const OVERRIDES: &[(&str, Override)] = &[(
    "1337x",
    Override {
        description: "Fix broken sort-search URL format - use /search/ instead",
        issue_url: None,
        added_date: "2024-11-28",
        patch: patch_1337x,
    },
)];

/// The 1337x search paths the patch installs (`CardigannOverrides.patch_1337x/1`).
const PATCH_1337X_PATHS: [&str; 4] = [
    "{{ if or .Query.Album .Query.Artist .Keywords }}search/{{ or .Query.Album .Query.Artist .Keywords }}/1/{{ else }}cat/Movies/{{ .Config.sort }}/{{ .Config.type }}/1/{{ end }}",
    "{{ if or .Query.Album .Query.Artist .Keywords }}search/{{ or .Query.Album .Query.Artist .Keywords }}/2/{{ else }}cat/TV/{{ .Config.sort }}/{{ .Config.type }}/1/{{ end }}",
    "{{ if or .Query.Album .Query.Artist .Keywords }}search/{{ or .Query.Album .Query.Artist .Keywords }}/3/{{ else }}cat/Music/{{ .Config.sort }}/{{ .Config.type }}/1/{{ end }}",
    "{{ if or .Query.Album .Query.Artist .Keywords }}search/{{ or .Query.Album .Query.Artist .Keywords }}/4/{{ else }}cat/Other/{{ .Config.sort }}/{{ .Config.type }}/1/{{ end }}",
];

/// Every registered override (`CardigannOverrides.list_overrides/0`).
#[must_use]
pub fn list_overrides() -> &'static [(&'static str, Override)] {
    OVERRIDES
}

/// Whether an override is registered for `indexer_id`
/// (`CardigannOverrides.has_override?/1`).
#[must_use]
pub fn has_override(indexer_id: &str) -> bool {
    get_override(indexer_id).is_some()
}

/// The override registered for `indexer_id`
/// (`CardigannOverrides.get_override/1`).
#[must_use]
pub fn get_override(indexer_id: &str) -> Option<&'static Override> {
    OVERRIDES
        .iter()
        .find(|(id, _)| *id == indexer_id)
        .map(|(_, entry)| entry)
}

/// Applies the registered patch to a definition's parsed YAML
/// (`CardigannOverrides.apply_overrides/2`), reporting whether one ran.
pub fn apply_overrides(indexer_id: &str, yaml_data: &mut Mapping) -> bool {
    let Some(entry) = get_override(indexer_id) else {
        return false;
    };
    tracing::info!(
        indexer = indexer_id,
        description = entry.description,
        "[CardigannOverrides] Applying patch"
    );
    (entry.patch)(yaml_data);
    true
}

/// Patch for 1337x: the upstream `/sort-search/...` paths answer an error page,
/// so searches use `/search/...` instead (`CardigannOverrides.patch_1337x/1`).
pub fn patch_1337x(yaml_data: &mut Mapping) {
    let paths = PATCH_1337X_PATHS
        .iter()
        .map(|path| {
            let mut entry = Mapping::new();
            entry.insert(
                Yaml::String("path".to_owned()),
                Yaml::String((*path).to_owned()),
            );
            Yaml::Mapping(entry)
        })
        .collect::<Vec<_>>();
    let search_key = Yaml::String("search".to_owned());
    if !yaml_data.contains_key(&search_key) {
        yaml_data.insert(search_key.clone(), Yaml::Mapping(Mapping::new()));
    }
    if let Some(Yaml::Mapping(search)) = yaml_data.get_mut(&search_key) {
        search.insert(Yaml::String("paths".to_owned()), Yaml::Sequence(paths));
    }
}

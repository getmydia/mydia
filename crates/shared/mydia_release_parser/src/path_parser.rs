#![expect(
    clippy::expect_used,
    reason = "static regular expressions are compile-time constants"
)]

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};

use crate::ExternalProvider;

const ROOT_FOLDERS: [&str; 13] = [
    "media",
    "tv",
    "shows",
    "series",
    "television",
    "video",
    "videos",
    "library",
    "content",
    "data",
    "home",
    "usr",
    "mnt",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderInfo {
    pub title: String,
    pub year: Option<i32>,
    pub external_id: Option<String>,
    pub external_provider: Option<ExternalProvider>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TvPathInfo {
    pub show_name: String,
    pub season: Option<i32>,
}

static SEASON_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"^Season[\s._-]?0?(\d{1,2})$",
        r"^S0?(\d{1,2})$",
        r"^Specials?$",
    ]
    .into_iter()
    .map(|pattern| {
        RegexBuilder::new(pattern)
            .unicode(false)
            .case_insensitive(true)
            .build()
            .expect("static pattern")
    })
    .collect()
});

static SPECIALS_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^Specials?$")
        .unicode(false)
        .case_insensitive(true)
        .build()
        .expect("static pattern")
});

static EXTERNAL_ID_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"[\[{]([Tt][Mm][Dd][Bb]|[Tt][Vv][Dd][Bb]|[Ii][Mm][Dd][Bb])(?:[Ii][Dd])?-([^\]} \t\n\r\f\v]+)[\]}]",
    )
    .expect("static pattern")
});

static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"\s+")
        .unicode(false)
        .build()
        .expect("static pattern")
});

static FOLDER_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(.+?)[ \t\n\r\f\v]*(?:\(([0-9]{4})\))?[ \t\n\r\f\v]*$").expect("static pattern")
});

pub fn season_from_segment(segment: &str) -> Option<i32> {
    if SPECIALS_PATTERN.is_match(segment) {
        return Some(0);
    }
    for pattern in SEASON_PATTERNS.iter() {
        if let Some(captures) = pattern.captures(segment) {
            if let Some(number) = captures.get(1) {
                if let Ok(season) = number.as_str().parse::<i32>() {
                    return Some(season);
                }
            }
        }
    }
    None
}

pub fn parse_season_folder(folder_name: &str) -> Option<i32> {
    season_from_segment(folder_name)
}

pub fn external_id_tags(name: &str) -> Vec<(ExternalProvider, String)> {
    EXTERNAL_ID_TAG
        .captures_iter(name)
        .filter_map(|captures| {
            let provider = captures.get(1)?.as_str().to_lowercase();
            let id = captures.get(2)?.as_str().to_string();
            let provider = match provider.as_str() {
                "tmdb" => ExternalProvider::Tmdb,
                "tvdb" => ExternalProvider::Tvdb,
                "imdb" => ExternalProvider::Imdb,
                _ => return None,
            };
            Some((provider, id))
        })
        .collect()
}

pub fn external_ids(name: &str) -> HashMap<ExternalProvider, String> {
    let mut ids: HashMap<ExternalProvider, String> = HashMap::new();
    for (provider, id) in external_id_tags(name) {
        ids.entry(provider).or_insert(id);
    }
    ids
}

pub fn strip_external_ids(name: &str) -> String {
    let replaced = EXTERNAL_ID_TAG.replace_all(name, " ");
    let collapsed = WHITESPACE.replace_all(&replaced, " ");
    collapsed.trim().to_string()
}

fn first_external_id(name: &str) -> (Option<ExternalProvider>, Option<String>) {
    let ids = external_ids(name);
    for provider in [
        ExternalProvider::Tmdb,
        ExternalProvider::Tvdb,
        ExternalProvider::Imdb,
    ] {
        if let Some(id) = ids.get(&provider) {
            return (Some(provider), Some(id.clone()));
        }
    }
    (None, None)
}

pub fn parse_movie_folder(folder_name: &str) -> Option<FolderInfo> {
    let (external_provider, external_id) = first_external_id(folder_name);
    let stripped = strip_external_ids(folder_name);
    let captures = FOLDER_PATTERN.captures(&stripped)?;
    let title = captures.get(1)?.as_str().trim().to_string();
    let year = caps_year(&captures);
    if title.chars().count() >= 2 && (year.is_some() || external_id.is_some()) {
        Some(FolderInfo {
            title,
            year,
            external_id,
            external_provider,
        })
    } else {
        None
    }
}

pub fn parse_tv_show_folder(folder_name: &str) -> Option<FolderInfo> {
    let (external_provider, external_id) = first_external_id(folder_name);
    let stripped = strip_external_ids(folder_name);
    let captures = FOLDER_PATTERN.captures(&stripped)?;
    let title = captures.get(1)?.as_str().trim().to_string();
    let year = caps_year(&captures);
    if title.chars().count() >= 2 {
        Some(FolderInfo {
            title,
            year,
            external_id,
            external_provider,
        })
    } else {
        None
    }
}

fn caps_year(captures: &regex::Captures<'_>) -> Option<i32> {
    let year_str = captures.get(2)?.as_str();
    if year_str.is_empty() {
        return None;
    }
    year_str
        .parse::<i32>()
        .ok()
        .filter(|year| (1900..=2100).contains(year))
}

pub fn extract_movie_from_path(path: &str) -> Option<FolderInfo> {
    let parent_folder = basename(&dirname(path));
    parse_movie_folder(&parent_folder)
}

pub fn extract_from_path(path: &str) -> Option<TvPathInfo> {
    let segments: Vec<String> = split_path(path)
        .into_iter()
        .filter(|segment| segment != "/" && !segment.is_empty())
        .collect();
    if segments.len() < 2 {
        return None;
    }
    let dir_segments = &segments[..segments.len() - 1];
    find_tv_structure(dir_segments).map(|(show_name, season)| TvPathInfo {
        show_name,
        season: Some(season),
    })
}

pub fn extract_tv_show_from_path(path: &str) -> Option<FolderInfo> {
    let segments: Vec<String> = split_path(path)
        .into_iter()
        .filter(|segment| segment != "/" && !segment.is_empty())
        .collect();
    if segments.len() < 3 {
        return None;
    }
    let dir_segments = &segments[..segments.len() - 1];
    let show_folder = find_show_folder(dir_segments)?;
    parse_tv_show_folder(&show_folder)
}

pub fn is_tv_path(path: &str) -> bool {
    extract_from_path(path).is_some()
}

fn find_show_folder(dir_segments: &[String]) -> Option<String> {
    for index in (0..dir_segments.len()).rev() {
        if parse_season_folder(&dir_segments[index]).is_some() && index > 0 {
            let show_folder = &dir_segments[index - 1];
            if valid_show_name(show_folder) {
                return Some(show_folder.clone());
            }
        }
    }
    None
}

fn find_tv_structure(dir_segments: &[String]) -> Option<(String, i32)> {
    for index in (0..dir_segments.len()).rev() {
        if let Some(season) = parse_season_folder(&dir_segments[index]) {
            if index > 0 {
                let show_name = &dir_segments[index - 1];
                if valid_show_name(show_name) {
                    return Some((show_name.clone(), season));
                }
            }
        }
    }
    None
}

fn valid_show_name(name: &str) -> bool {
    let normalized = name.to_lowercase();
    !ROOT_FOLDERS.contains(&normalized.as_str())
        && name.chars().count() >= 2
        && !name.starts_with('.')
}

pub fn split_path(path: &str) -> Vec<String> {
    let mut segments = Vec::new();
    if path.starts_with('/') {
        segments.push("/".to_string());
    }
    for segment in path.split('/') {
        if !segment.is_empty() {
            segments.push(segment.to_string());
        }
    }
    segments
}

pub fn basename(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed.rsplit('/').next().unwrap_or("").to_string()
}

pub fn dirname(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    if path == "/" {
        return "/".to_string();
    }
    if path.ends_with('/') {
        let trimmed = path.trim_end_matches('/');
        return if trimmed.is_empty() {
            "/".to_string()
        } else {
            trimmed.to_string()
        };
    }
    match path.rfind('/') {
        None => ".".to_string(),
        Some(0) => "/".to_string(),
        Some(index) => {
            let prefix = &path[..index];
            let trimmed = prefix.trim_end_matches('/');
            if trimmed.is_empty() {
                "/".to_string()
            } else {
                trimmed.to_string()
            }
        }
    }
}

pub fn extname(path: &str) -> String {
    let base = basename(path);
    if base.is_empty() {
        return String::new();
    }
    match base.rfind('.') {
        None | Some(0) => String::new(),
        Some(index) => base[index..].to_string(),
    }
}

pub fn rootname(path: &str) -> String {
    let ext = extname(path);
    if ext.is_empty() {
        path.to_string()
    } else {
        path[..path.len() - ext.len()].to_string()
    }
}

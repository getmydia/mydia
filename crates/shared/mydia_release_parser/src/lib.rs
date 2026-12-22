#![expect(
    clippy::expect_used,
    reason = "static regular expressions are compile-time constants"
)]
#![allow(
    clippy::cast_precision_loss,
    clippy::collapsible_if,
    clippy::collapsible_match,
    clippy::collapsible_str_replace,
    clippy::elidable_lifetime_names,
    clippy::float_cmp,
    clippy::if_same_then_else,
    clippy::match_same_arms,
    clippy::needless_pass_by_value,
    clippy::redundant_closure,
    clippy::ref_option,
    clippy::type_complexity,
    reason = "faithful port of Elixir stage structure, float comparisons, and contract signatures"
)]

pub mod candidate;
pub mod classifier;
pub mod config;
pub mod episode_title;
pub mod hdr;
pub mod path_parser;
pub mod quality_extractor;
pub mod release_group;
pub mod resolver;
pub mod sample_detector;
pub mod series_pack;
pub mod target_context;
pub mod text;
pub mod title_assembler;
pub mod token;
pub mod tokenizer;
pub mod vocabulary;
pub mod vocabulary_entry;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};

pub use hdr::HdrBase;
pub use target_context::{ExternalIds, TargetContext};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaType {
    Movie,
    TvShow,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExternalProvider {
    Tmdb,
    Tvdb,
    Imdb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectionMethod {
    Filename,
    Folder,
    Duration,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Quality {
    pub resolution: Option<String>,
    pub source: Option<String>,
    pub codec: Option<String>,
    pub audio: Option<String>,
    pub hdr_format: Option<HdrBase>,
    pub dolby_vision: bool,
    pub proper: bool,
    pub repack: bool,
}

impl Quality {
    pub fn is_empty(&self) -> bool {
        self.resolution.is_none()
            && self.source.is_none()
            && self.codec.is_none()
            && self.audio.is_none()
            && !self.hdr()
    }

    pub fn hdr(&self) -> bool {
        self.hdr_format.is_some() || self.dolby_vision
    }

    pub fn format(&self) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        for value in [&self.resolution, &self.source, &self.codec, &self.audio]
            .into_iter()
            .flatten()
        {
            parts.push(value.clone());
        }
        if let Some(label) = hdr::display_for(self.hdr_format, self.dolby_vision) {
            parts.push(label);
        }
        if self.proper {
            parts.push("PROPER".to_string());
        }
        if self.repack {
            parts.push("REPACK".to_string());
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(" "))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EngineFlags {
    pub binding_suspect: bool,
    pub parsed_title_unbound: Option<String>,
    pub season_out_of_range: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedFileInfo {
    pub r#type: MediaType,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub season: Option<i32>,
    pub episodes: Option<Vec<i32>>,
    pub quality: Quality,
    pub release_group: Option<String>,
    pub confidence: f64,
    pub original_filename: String,
    pub external_id: Option<String>,
    pub external_provider: Option<ExternalProvider>,
    pub is_sample: bool,
    pub is_trailer: bool,
    pub is_extra: bool,
    pub detection_method: Option<DetectionMethod>,
    pub detected_folder: Option<String>,
    pub field_confidence: Option<BTreeMap<String, f64>>,
    pub engine_flags: Option<EngineFlags>,
}

impl ParsedFileInfo {
    pub fn primary_episode(&self) -> Option<i32> {
        self.episodes
            .as_ref()
            .and_then(|episodes| episodes.first().copied())
    }
}

#[derive(Debug, Clone, Default)]
pub struct ParseOptions<'a> {
    pub standardize: bool,
    pub target: Option<&'a TargetContext>,
}

static SITE_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^[ \t\n\r\f\v]*(?:[\[\(\{][ \t\n\r\f\v]*[wW]{3}\.[A-Za-z0-9_.\-]+[ \t\n\r\f\v]*[\]\)\}][ \t\n\r\f\v]*|[wW]{3}\.[A-Za-z0-9_\-]+(?:\.[A-Za-z0-9_\-]+)*[ \t\n\r\f\v]*[-–—:|]+[ \t\n\r\f\v]*|[wW]{3}\.[A-Za-z0-9_\-]+\.[a-zA-Z]{2,6}[ \t\n\r\f\v]+)",
    )
    .expect("static pattern")
});

static FULLWIDTH_SITE_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(r"^\s*(?:【[^】]*www\.[^】]*】|［[^］]*www\.[^］]*］)\s*")
        .case_insensitive(true)
        .build()
        .expect("static pattern")
});

pub fn parse(filename: &str) -> ParsedFileInfo {
    parse_with_options(filename, &ParseOptions::default())
}

pub fn parse_with_options<'a>(filename: &str, opts: &ParseOptions<'a>) -> ParsedFileInfo {
    let basename = path_parser::basename(filename);
    let result = strip_site_prefix(&basename);
    let mut resolver_result = tokenize_classify_resolve(&result, opts.target);
    // A target already fixes the type and the title.
    if opts.target.is_none() && series_pack::is_complete_series(&result) {
        resolver_result.r#type = MediaType::TvShow;
        resolver_result.title = resolver_result
            .title
            .as_deref()
            .map(series_pack::strip_complete_series);
    }
    build_parsed_file_info(resolver_result, filename, opts.standardize)
}

pub fn parse_with_path(file_path: &str) -> ParsedFileInfo {
    parse_with_path_options(file_path, &ParseOptions::default())
}

pub fn parse_with_path_options<'a>(file_path: &str, opts: &ParseOptions<'a>) -> ParsedFileInfo {
    let filename = path_parser::basename(file_path);
    let filename_result = parse_with_options(&filename, opts);

    if let Some(tv) = path_parser::extract_from_path(file_path) {
        let tv_folder_info = path_parser::extract_tv_show_from_path(file_path);
        merge_tv_folder(filename_result, &filename, file_path, tv, tv_folder_info)
    } else if let Some(movie) = path_parser::extract_movie_from_path(file_path) {
        merge_movie_folder(filename_result, &filename, file_path, movie)
    } else {
        sample_detector::apply_detection(filename_result, file_path)
    }
}

fn strip_site_prefix(filename: &str) -> String {
    let after_fullwidth = replace_first(&FULLWIDTH_SITE_PREFIX_RE, filename);
    let stripped = replace_first(&SITE_PREFIX_RE, &after_fullwidth);
    if stripped.trim().is_empty() {
        filename.to_string()
    } else {
        stripped
    }
}

fn replace_first(regex: &Regex, input: &str) -> String {
    match regex.find(input) {
        Some(matched) => format!("{}{}", &input[..matched.start()], &input[matched.end()..]),
        None => input.to_string(),
    }
}

fn tokenize_classify_resolve(
    filename: &str,
    target: Option<&TargetContext>,
) -> resolver::ResolverResult {
    let (prepared, detected_group, group_offset) = release_group::strip_trailing(filename);
    let tokens = tokenizer::tokenize(&prepared);
    let anchors = tokenizer::anchor_positions(&prepared);
    let classified = classifier::classify(&tokens, &anchors);
    let classified = release_group::drop_sources(classified, group_offset);
    let mut resolver_result = resolver::resolve(&classified, target);
    let resolver_group = resolver_result.release_group.take();
    resolver_result.release_group = detected_group.or(resolver_group);
    resolver_result
}

fn build_parsed_file_info(
    resolver_result: resolver::ResolverResult,
    filename: &str,
    standardize_quality: bool,
) -> ParsedFileInfo {
    let quality = quality_extractor::extract(&resolver_result, standardize_quality);
    let title = resolver_result.title.clone();
    let year = resolver_result.year;
    let season = resolver_result.season;
    let episodes = normalize_episodes(resolver_result.episodes.clone());
    let release_group = resolver_result.release_group.clone();

    let media_type = if resolver_result.r#type == MediaType::TvShow {
        MediaType::TvShow
    } else if season.is_some() || episodes.is_some() {
        MediaType::TvShow
    } else {
        infer_media_type(resolver_result.r#type, &title, year, &quality)
    };

    let confidence = match media_type {
        MediaType::TvShow => calculate_tv_confidence(&title, season, &episodes, &quality),
        MediaType::Movie => calculate_movie_confidence(&title, year, &quality),
        MediaType::Unknown => 0.0,
    };

    let mut field_confidence = resolver_result.field_confidence.clone();
    if let Some(binding) = resolver_result.binding_confidence {
        field_confidence.insert("binding".to_string(), binding);
    }
    let field_confidence = if field_confidence.is_empty() {
        None
    } else {
        Some(field_confidence)
    };

    ParsedFileInfo {
        r#type: media_type,
        title,
        year,
        season,
        episodes,
        quality,
        release_group,
        confidence,
        original_filename: filename.to_string(),
        external_id: None,
        external_provider: None,
        is_sample: false,
        is_trailer: false,
        is_extra: false,
        detection_method: None,
        detected_folder: None,
        field_confidence,
        engine_flags: resolver_result.engine_flags,
    }
}

fn normalize_episodes(episodes: Option<Vec<i32>>) -> Option<Vec<i32>> {
    match episodes {
        None => None,
        Some(list) if list.is_empty() => None,
        Some(list) => Some(list),
    }
}

fn infer_media_type(
    media_type: MediaType,
    _title: &Option<String>,
    year: Option<i32>,
    quality: &Quality,
) -> MediaType {
    if media_type == MediaType::Movie {
        return MediaType::Movie;
    }
    let has_year = year.is_some();
    let has_quality =
        !quality.is_empty() && (quality.resolution.is_some() || quality.source.is_some());
    if has_year || has_quality {
        MediaType::Movie
    } else {
        MediaType::Unknown
    }
}

fn calculate_tv_confidence(
    title: &Option<String>,
    season: Option<i32>,
    episodes: &Option<Vec<i32>>,
    quality: &Quality,
) -> f64 {
    let mut confidence: f64 = 0.6;
    if title.as_ref().is_some_and(|title| !title.is_empty()) {
        confidence += 0.15;
    }
    if season.is_some() {
        confidence += 0.1;
    }
    if episodes
        .as_ref()
        .is_some_and(|episodes| !episodes.is_empty())
    {
        confidence += 0.1;
    }
    if quality.resolution.is_some() {
        confidence += 0.05;
    }
    confidence.min(1.0)
}

fn calculate_movie_confidence(title: &Option<String>, year: Option<i32>, quality: &Quality) -> f64 {
    let has_year = year.is_some();
    let has_quality =
        !quality.is_empty() && (quality.resolution.is_some() || quality.source.is_some());
    let has_good_title = title.as_ref().is_some_and(|title| title.len() > 3);

    let base: f64 = if !has_good_title && !has_year && !has_quality {
        0.0
    } else if !has_year && !has_quality {
        0.2
    } else {
        0.5
    };

    let mut confidence = base;
    if has_good_title {
        confidence += 0.2;
    }
    if has_year {
        confidence += 0.15;
    }
    if quality.resolution.is_some() {
        confidence += 0.1;
    }
    if quality.source.is_some() {
        confidence += 0.05;
    }
    confidence.min(1.0)
}

fn merge_tv_folder(
    filename_result: ParsedFileInfo,
    filename: &str,
    file_path: &str,
    tv: path_parser::TvPathInfo,
    tv_folder_info: Option<path_parser::FolderInfo>,
) -> ParsedFileInfo {
    let folder_title = match &tv_folder_info {
        Some(info) => info.title.clone(),
        None => tv.show_name.clone(),
    };
    let folder_year = tv_folder_info.as_ref().and_then(|info| info.year);
    let external_id = tv_folder_info
        .as_ref()
        .and_then(|info| info.external_id.clone());
    let external_provider = tv_folder_info
        .as_ref()
        .and_then(|info| info.external_provider);

    let base_confidence = folder_enhanced_tv_confidence(&filename_result, &folder_title, tv.season);
    let confidence = if external_id.is_some() {
        (base_confidence + 0.20).min(1.0)
    } else {
        base_confidence
    };

    let episodes = normalize_episodes(filename_result.episodes.clone()).or_else(|| {
        tv.season
            .and_then(|_| series_pack::leading_episode(filename))
            .map(|episode| vec![episode])
    });
    let merged = ParsedFileInfo {
        r#type: MediaType::TvShow,
        title: Some(folder_title),
        year: folder_year.or(filename_result.year),
        season: tv.season.or(filename_result.season),
        episodes,
        quality: filename_result.quality.clone(),
        release_group: filename_result.release_group.clone(),
        confidence,
        original_filename: filename.to_string(),
        external_id,
        external_provider,
        is_sample: false,
        is_trailer: false,
        is_extra: false,
        detection_method: None,
        detected_folder: None,
        field_confidence: filename_result.field_confidence.clone(),
        engine_flags: filename_result.engine_flags.clone(),
    };
    sample_detector::apply_detection(merged, file_path)
}

fn merge_movie_folder(
    filename_result: ParsedFileInfo,
    filename: &str,
    file_path: &str,
    movie_info: path_parser::FolderInfo,
) -> ParsedFileInfo {
    let confidence = movie_folder_confidence(&movie_info, &filename_result);
    let merged = ParsedFileInfo {
        r#type: MediaType::Movie,
        title: Some(movie_info.title.clone()),
        year: movie_info.year.or(filename_result.year),
        season: None,
        episodes: None,
        quality: filename_result.quality.clone(),
        release_group: filename_result.release_group.clone(),
        confidence,
        original_filename: filename.to_string(),
        external_id: movie_info.external_id.clone(),
        external_provider: movie_info.external_provider,
        is_sample: false,
        is_trailer: false,
        is_extra: false,
        detection_method: None,
        detected_folder: None,
        field_confidence: filename_result.field_confidence.clone(),
        engine_flags: filename_result.engine_flags.clone(),
    };
    sample_detector::apply_detection(merged, file_path)
}

fn folder_enhanced_tv_confidence(
    filename_result: &ParsedFileInfo,
    show_name: &str,
    folder_season: Option<i32>,
) -> f64 {
    let base: f64 = 0.50;
    let episode_factor: f64 = if filename_result
        .episodes
        .as_ref()
        .is_some_and(|episodes| !episodes.is_empty())
    {
        0.20
    } else {
        -0.15
    };
    let type_factor = match filename_result.r#type {
        MediaType::TvShow => 0.15,
        MediaType::Movie => -0.20,
        MediaType::Unknown => -0.05,
    };
    let season_factor = match filename_result.season {
        None => 0.0,
        Some(season) if folder_season == Some(season) => 0.10,
        Some(_) => -0.10,
    };
    let title_factor = match &filename_result.title {
        None => 0.0,
        Some(title) => {
            let similarity = text::title_similarity(show_name, title);
            if similarity >= 0.8 {
                0.15
            } else if similarity >= 0.5 {
                0.0
            } else if similarity >= 0.3 {
                -0.10
            } else {
                -0.20
            }
        }
    };
    let quality_factor = if filename_result.quality.resolution.is_some() {
        0.02
    } else {
        0.0
    };
    (base + episode_factor + type_factor + season_factor + title_factor + quality_factor)
        .clamp(0.0, 1.0)
}

fn movie_folder_confidence(
    movie_info: &path_parser::FolderInfo,
    filename_result: &ParsedFileInfo,
) -> f64 {
    let base: f64 = 0.60;
    let external_id_bonus: f64 = if movie_info.external_id.is_some() {
        0.30
    } else {
        0.0
    };
    let year_bonus = if movie_info.year.is_some() { 0.05 } else { 0.0 };
    let title_agreement_bonus = match &filename_result.title {
        None => 0.0,
        Some(title) => {
            if text::title_similarity(&movie_info.title, title) >= 0.7 {
                0.05
            } else {
                0.0
            }
        }
    };
    (base + external_id_bonus + year_bonus + title_agreement_bonus).min(1.0)
}

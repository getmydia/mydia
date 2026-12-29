//! The provider structs (`Mydia.Metadata.Structs.*`) and their parsers.
//!
//! Every parser reads the relay's JSON the way Elixir's `from_api_response`
//! does: a missing or mistyped field is `None` (or empty), never an error.
//! Field names serialize as Elixir's struct fields, so a [`MediaMetadata`]
//! serializes to the map Elixir stores in `media_items.metadata`; dates are
//! ISO `YYYY-MM-DD` strings.

use std::fmt;
use std::str::FromStr;

use chrono::{Datelike as _, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;

/// Movie or TV show (`:movie | :tv_show`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Movie,
    TvShow,
}

impl MediaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::TvShow => "tv_show",
        }
    }

    /// `movie` or `tv_show`; anything else is `None`.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "movie" => Some(Self::Movie),
            "tv_show" => Some(Self::TvShow),
            _ => None,
        }
    }
}

/// The provider that owns an id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Tmdb,
    Tvdb,
}

impl Provider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tmdb => "tmdb",
            Self::Tvdb => "tvdb",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "tmdb" => Some(Self::Tmdb),
            "tvdb" => Some(Self::Tvdb),
            _ => None,
        }
    }
}

/// A provider-tagged id (`Mydia.Metadata.Ref`): `tmdb:603`, `tvdb:280619`.
/// TMDB and TVDB number their catalogs independently, so every fetch takes
/// one of these rather than a bare id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ref {
    pub provider: Provider,
    pub id: i64,
}

impl Ref {
    pub fn tmdb(id: i64) -> Self {
        Self {
            provider: Provider::Tmdb,
            id,
        }
    }

    pub fn tvdb(id: i64) -> Self {
        Self {
            provider: Provider::Tvdb,
            id,
        }
    }

    /// `Ref.tmdb_id/1`.
    pub fn tmdb_id(self) -> Option<i64> {
        (self.provider == Provider::Tmdb).then_some(self.id)
    }

    /// `Ref.from_search_result/1`; `None` when the result's id is not a
    /// positive integer.
    pub fn from_search_result(result: &SearchResult) -> Option<Self> {
        let id = result
            .provider_id
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0)?;
        Some(Self {
            provider: result.provider,
            id,
        })
    }
}

impl fmt::Display for Ref {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.provider.as_str(), self.id)
    }
}

impl FromStr for Ref {
    type Err = ();

    /// `Ref.parse/1`: `tmdb:<positive int>` or `tvdb:<positive int>`.
    fn from_str(s: &str) -> Result<Self, ()> {
        let (tag, id) = s.split_once(':').ok_or(())?;
        let provider = Provider::parse(tag).ok_or(())?;
        let id = id.parse::<i64>().map_err(|_| ())?;
        if id <= 0 {
            return Err(());
        }
        Ok(Self { provider, id })
    }
}

/// A search or list hit (`SearchResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SearchResult {
    pub provider_id: String,
    pub provider: Provider,
    pub media_type: MediaKind,
    pub title: Option<String>,
    pub name: Option<String>,
    pub original_title: Option<String>,
    pub original_name: Option<String>,
    pub year: Option<i32>,
    pub release_date: Option<String>,
    pub first_air_date: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub id: Option<i64>,
    pub imdb_id: Option<String>,
    pub overview: Option<String>,
    pub popularity: Option<f64>,
    pub vote_average: Option<f64>,
    pub vote_count: Option<i64>,
    pub original_language: Option<String>,
    pub content_rating: Option<String>,
    pub genre_ids: Vec<i64>,
    pub origin_country: Vec<String>,
}

impl SearchResult {
    /// `SearchResult.from_api_response/2`. `media_type` overrides the hit's
    /// own `media_type` (endpoint-specific searches carry none).
    pub fn from_api(data: &Value, media_type: Option<MediaKind>) -> Self {
        let media_type = media_type.unwrap_or_else(|| match str_at(data, "media_type") {
            Some("tv") => MediaKind::TvShow,
            _ => MediaKind::Movie,
        });
        let (title, date_key) = match media_type {
            MediaKind::Movie => (
                string(data, "title").or_else(|| string(data, "name")),
                "release_date",
            ),
            MediaKind::TvShow => (
                string(data, "name").or_else(|| string(data, "title")),
                "first_air_date",
            ),
        };
        Self {
            provider_id: id_string(data.get("id")),
            provider: Provider::Tmdb,
            media_type,
            title,
            name: string(data, "name"),
            original_title: string(data, "original_title")
                .or_else(|| string(data, "original_name")),
            original_name: string(data, "original_name"),
            year: str_at(data, date_key).and_then(year_of),
            release_date: string(data, "release_date"),
            first_air_date: string(data, "first_air_date"),
            poster_path: string(data, "poster_path"),
            backdrop_path: string(data, "backdrop_path"),
            id: int(data, "id"),
            imdb_id: string(data, "imdb_id"),
            overview: string(data, "overview"),
            popularity: float(data, "popularity"),
            vote_average: float(data, "vote_average"),
            vote_count: int(data, "vote_count"),
            original_language: string(data, "original_language"),
            content_rating: None,
            genre_ids: wrap(data.get("genre_ids"))
                .into_iter()
                .filter_map(Value::as_i64)
                .collect(),
            origin_country: strings(data.get("origin_country")),
        }
    }

    /// The title to show: `title`, else `name`.
    pub fn display_title(&self) -> Option<&str> {
        self.title.as_deref().or(self.name.as_deref())
    }
}

/// A cast member (`CastMember`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CastMember {
    pub name: Option<String>,
    pub character: Option<String>,
    pub order: Option<i64>,
    pub profile_path: Option<String>,
    pub tmdb_person_id: Option<i64>,
}

/// A crew member (`CrewMember`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CrewMember {
    pub name: Option<String>,
    pub job: Option<String>,
    pub department: Option<String>,
    pub profile_path: Option<String>,
}

/// A trailer or teaser (`Video`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Video {
    pub id: Option<String>,
    pub key: Option<String>,
    pub name: Option<String>,
    pub site: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub official: Option<bool>,
    /// ISO 8601, as the provider sent it, when it parses.
    pub published_at: Option<String>,
}

impl Video {
    fn from_api(data: &Value) -> Self {
        Self {
            id: id_opt(data.get("id")),
            key: string(data, "key"),
            name: string(data, "name"),
            site: string(data, "site"),
            kind: string(data, "type"),
            official: data.get("official").and_then(Value::as_bool),
            published_at: string(data, "published_at")
                .filter(|s| chrono::DateTime::parse_from_rfc3339(s).is_ok()),
        }
    }

    /// `Video.from_tvdb_trailers/2`: `YouTube` trailers only, those in a
    /// preferred language first, at most five.
    pub(crate) fn from_tvdb_trailers(trailers: Option<&Value>, preferred: &[String]) -> Vec<Self> {
        let mut found: Vec<(usize, Self)> = wrap(trailers)
            .into_iter()
            .filter_map(|t| {
                let key = youtube_key(str_at(t, "url")?)?;
                let rank = str_at(t, "language")
                    .and_then(|l| preferred.iter().position(|p| p == l))
                    .unwrap_or(preferred.len());
                Some((
                    rank,
                    Self {
                        id: id_opt(t.get("id")),
                        key: Some(key),
                        name: string(t, "name"),
                        site: Some("YouTube".to_owned()),
                        kind: Some("Trailer".to_owned()),
                        official: None,
                        published_at: None,
                    },
                ))
            })
            .collect();
        found.sort_by_key(|(rank, _)| *rank);
        found.into_iter().take(MAX_VIDEOS).map(|(_, v)| v).collect()
    }
}

const MAX_VIDEOS: usize = 5;

/// The `YouTube` key of a watch, embed, shorts or `youtu.be` URL.
fn youtube_key(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    let segments: Vec<&str> = url
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();
    let present = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    match host.as_str() {
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" => {
            match segments.as_slice() {
                ["embed" | "v" | "shorts", key, ..] => present(key),
                _ => url
                    .query_pairs()
                    .find(|(k, _)| k == "v")
                    .and_then(|(_, v)| present(&v)),
            }
        }
        "youtu.be" | "www.youtu.be" => match segments.as_slice() {
            [key] => present(key),
            _ => None,
        },
        _ => None,
    }
}

/// The ids of the other providers (`external_ids`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ExternalIds {
    pub tmdb: Option<i64>,
    pub tvdb: Option<i64>,
    pub imdb: Option<String>,
}

/// One season in a show's season list (`SeasonInfo`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SeasonInfo {
    pub season_number: Option<i64>,
    pub name: Option<String>,
    pub overview: Option<String>,
    pub air_date: Option<String>,
    pub episode_count: Option<i64>,
    pub poster_path: Option<String>,
    pub tvdb_season_id: Option<i64>,
}

impl SeasonInfo {
    fn from_api(data: &Value) -> Self {
        Self {
            season_number: int(data, "season_number"),
            name: string(data, "name"),
            overview: string(data, "overview"),
            air_date: string(data, "air_date"),
            episode_count: int(data, "episode_count"),
            poster_path: string(data, "poster_path"),
            tvdb_season_id: int(data, "tvdb_season_id"),
        }
    }
}

/// Full metadata of a movie or show (`MediaMetadata`, schema version 3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct MediaMetadata {
    pub provider_id: String,
    pub provider: Provider,
    pub media_type: MediaKind,
    pub id: Option<i64>,
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub release_date: Option<String>,
    pub overview: Option<String>,
    pub tagline: Option<String>,
    pub runtime: Option<i64>,
    pub status: Option<String>,
    pub content_rating: Option<String>,
    pub genres: Vec<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub popularity: Option<f64>,
    pub vote_average: Option<f64>,
    pub vote_count: Option<i64>,
    pub imdb_id: Option<String>,
    pub external_ids: Option<ExternalIds>,
    pub production_companies: Vec<String>,
    pub production_countries: Vec<String>,
    pub spoken_languages: Vec<String>,
    pub homepage: Option<String>,
    pub cast: Vec<CastMember>,
    pub crew: Vec<CrewMember>,
    pub alternative_titles: Vec<String>,
    pub videos: Vec<Video>,
    pub recommended_tmdb_ids: Vec<i64>,
    pub origin_country: Vec<String>,
    pub original_language: Option<String>,
    pub collection_id: Option<i64>,
    pub collection_name: Option<String>,
    pub digital_release_date: Option<String>,
    pub physical_release_date: Option<String>,
    pub number_of_seasons: Option<i64>,
    pub number_of_episodes: Option<i64>,
    pub episode_run_time: Option<Vec<i64>>,
    pub first_air_date: Option<String>,
    pub last_air_date: Option<String>,
    pub in_production: Option<bool>,
    pub seasons: Option<Vec<SeasonInfo>>,
    pub schema_version: u32,
}

/// `MediaMetadata.schema_version/0`, one past Elixir's 3: version 4 gives a
/// TVDB show its TMDB score.
pub const SCHEMA_VERSION: u32 = 4;

impl MediaMetadata {
    /// `MediaMetadata.from_api_response/3` on a TMDB details response (or a
    /// TVDB one already transformed into TMDB's shape).
    #[expect(
        clippy::too_many_lines,
        reason = "one field per line, as Elixir's struct"
    )]
    pub fn from_api(data: &Value, media_type: MediaKind, provider_id: &str) -> Self {
        let (title, date_key) = match media_type {
            MediaKind::Movie => (
                string(data, "title").or_else(|| string(data, "name")),
                "release_date",
            ),
            MediaKind::TvShow => (
                string(data, "name").or_else(|| string(data, "title")),
                "first_air_date",
            ),
        };
        let (collection_id, collection_name) = match data.get("belongs_to_collection") {
            Some(c) if c.get("id").is_some_and(Value::is_i64) && c.get("name").is_some() => {
                (int(c, "id"), string(c, "name"))
            }
            _ => (None, None),
        };
        let external_ids = data
            .get("external_ids")
            .filter(|v| v.is_object())
            .map(|ids| ExternalIds {
                tmdb: external_int(ids.get("tmdb_id")),
                tvdb: external_int(ids.get("tvdb_id")),
                imdb: string(ids, "imdb_id").filter(|s| !s.is_empty()),
            });
        let credits = data.get("credits");
        let mut meta = Self {
            id: int(data, "id"),
            provider_id: provider_id.to_owned(),
            provider: Provider::Tmdb,
            title,
            original_title: string(data, "original_title")
                .or_else(|| string(data, "original_name")),
            year: str_at(data, date_key).and_then(year_of),
            release_date: str_at(data, date_key).and_then(date),
            media_type,
            overview: string(data, "overview"),
            tagline: string(data, "tagline"),
            runtime: match media_type {
                MediaKind::Movie => int(data, "runtime"),
                MediaKind::TvShow => wrap(data.get("episode_run_time"))
                    .first()
                    .and_then(|v| v.as_i64()),
            },
            status: string(data, "status"),
            content_rating: content_rating(data, media_type),
            genres: names(data.get("genres"), "name"),
            poster_path: string(data, "poster_path"),
            backdrop_path: string(data, "backdrop_path"),
            popularity: float(data, "popularity"),
            vote_average: float(data, "vote_average"),
            vote_count: int(data, "vote_count"),
            imdb_id: string(data, "imdb_id")
                .or_else(|| external_ids.as_ref().and_then(|e| e.imdb.clone())),
            external_ids,
            production_companies: names(data.get("production_companies"), "name"),
            production_countries: names(data.get("production_countries"), "iso_3166_1"),
            spoken_languages: names(data.get("spoken_languages"), "iso_639_1"),
            homepage: string(data, "homepage"),
            cast: credits
                .map(|c| list(c.get("cast")))
                .unwrap_or_default()
                .into_iter()
                .take(20)
                .map(|m| CastMember {
                    name: string(m, "name"),
                    character: string(m, "character"),
                    order: int(m, "order"),
                    profile_path: string(m, "profile_path"),
                    tmdb_person_id: int(m, "id"),
                })
                .collect(),
            crew: credits
                .map(|c| list(c.get("crew")))
                .unwrap_or_default()
                .into_iter()
                .filter(|m| {
                    matches!(
                        str_at(m, "job"),
                        Some("Director" | "Producer" | "Writer" | "Screenplay")
                    )
                })
                .take(10)
                .map(|m| CrewMember {
                    name: string(m, "name"),
                    job: string(m, "job"),
                    department: string(m, "department"),
                    profile_path: string(m, "profile_path"),
                })
                .collect(),
            alternative_titles: alternative_titles(data.get("alternative_titles")),
            videos: videos(data.get("videos")),
            recommended_tmdb_ids: data
                .get("recommendations")
                .map(|r| list(r.get("results")))
                .unwrap_or_default()
                .into_iter()
                .take(20)
                .filter_map(|r| r.get("id").and_then(Value::as_i64))
                .collect(),
            origin_country: strings(data.get("origin_country")),
            original_language: string(data, "original_language"),
            collection_id,
            collection_name,
            digital_release_date: None,
            physical_release_date: None,
            number_of_seasons: None,
            number_of_episodes: None,
            episode_run_time: None,
            first_air_date: None,
            last_air_date: None,
            in_production: None,
            seasons: None,
            schema_version: SCHEMA_VERSION,
        };
        match media_type {
            MediaKind::TvShow => {
                meta.number_of_seasons = int(data, "number_of_seasons");
                meta.number_of_episodes = int(data, "number_of_episodes");
                meta.episode_run_time = data
                    .get("episode_run_time")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_i64).collect());
                meta.first_air_date = str_at(data, "first_air_date").and_then(date);
                meta.last_air_date = str_at(data, "last_air_date").and_then(date);
                meta.in_production = data.get("in_production").and_then(Value::as_bool);
                meta.seasons = Some(
                    list(data.get("seasons"))
                        .into_iter()
                        .map(SeasonInfo::from_api)
                        .collect(),
                );
            }
            MediaKind::Movie => {
                meta.digital_release_date = earliest_release_of_type(data, 4);
                meta.physical_release_date = earliest_release_of_type(data, 5);
            }
        }
        meta
    }

    /// The TMDB id: the id itself for a TMDB title, else the cross-reference.
    pub fn tmdb_id(&self) -> Option<i64> {
        match self.provider {
            Provider::Tmdb => self.provider_id.parse().ok(),
            Provider::Tvdb => self.external_ids.as_ref().and_then(|e| e.tmdb),
        }
    }
}

fn earliest_release_of_type(data: &Value, kind: i64) -> Option<String> {
    let results = data.get("release_dates")?.get("results")?.as_array()?;
    results
        .iter()
        .flat_map(|r| wrap(r.get("release_dates")))
        .filter(|e| e.get("type").and_then(Value::as_i64) == Some(kind))
        .filter_map(|e| str_at(e, "release_date"))
        .filter_map(|d| date(d.get(..10).unwrap_or(d)))
        .min()
}

/// Certification preference, then the first entry that has one.
const CERTIFICATION_REGIONS: [&str; 2] = ["US", "GB"];

fn content_rating(data: &Value, media_type: MediaKind) -> Option<String> {
    let value = |entry: &Value| -> Option<String> {
        match media_type {
            MediaKind::Movie => wrap(entry.get("release_dates"))
                .into_iter()
                .find_map(|d| present(str_at(d, "certification"))),
            MediaKind::TvShow => present(str_at(entry, "rating")),
        }
    };
    let key = match media_type {
        MediaKind::Movie => "release_dates",
        MediaKind::TvShow => "content_ratings",
    };
    let results = data.get(key)?.get("results")?.as_array()?;
    CERTIFICATION_REGIONS
        .iter()
        .find_map(|code| {
            results
                .iter()
                .rev()
                .find(|r| str_at(r, "iso_3166_1") == Some(code))
                .and_then(value)
        })
        .or_else(|| results.iter().find_map(value))
}

fn alternative_titles(value: Option<&Value>) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    let titles = value
        .get("titles")
        .filter(|t| t.is_array())
        .or_else(|| value.get("results").filter(|t| t.is_array()));
    let mut out: Vec<String> = Vec::new();
    for title in list(titles).into_iter().filter_map(|t| str_at(t, "title")) {
        if !out.iter().any(|o| o == title) {
            out.push(title.to_owned());
        }
    }
    out
}

/// `YouTube` trailers then teasers; within a type official first, newest
/// first (Elixir sorts `{official, published_at}` descending, where
/// `true > nil > false` and any date beats none).
fn videos(value: Option<&Value>) -> Vec<Video> {
    let rank = |v: &Value| match str_at(v, "type") {
        Some("Trailer") => Some(0),
        Some("Teaser") => Some(1),
        _ => None,
    };
    let official = |v: &Value| match v.get("official") {
        Some(Value::Bool(true)) => 2,
        Some(Value::Bool(false)) => 0,
        _ => 1,
    };
    let mut found: Vec<&Value> = value
        .map(|v| list(v.get("results")))
        .unwrap_or_default()
        .into_iter()
        .filter(|v| str_at(v, "site") == Some("YouTube") && rank(v).is_some())
        .collect();
    found.sort_by(|a, b| {
        (official(b), str_at(b, "published_at")).cmp(&(official(a), str_at(a, "published_at")))
    });
    found.sort_by_key(|v| rank(v));
    found
        .into_iter()
        .take(MAX_VIDEOS)
        .map(Video::from_api)
        .collect()
}

/// One episode (`EpisodeData`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct EpisodeData {
    pub season_number: Option<i64>,
    pub episode_number: Option<i64>,
    pub name: Option<String>,
    pub overview: Option<String>,
    pub air_date: Option<String>,
    pub runtime: Option<i64>,
    pub still_path: Option<String>,
    pub vote_average: Option<f64>,
    pub vote_count: Option<i64>,
    pub absolute_number: Option<i64>,
    pub provider_episode_id: Option<String>,
}

impl EpisodeData {
    fn from_api(data: &Value) -> Self {
        Self {
            season_number: int(data, "season_number"),
            episode_number: int(data, "episode_number"),
            name: string(data, "name"),
            overview: string(data, "overview"),
            air_date: str_at(data, "air_date").and_then(date),
            runtime: int(data, "runtime"),
            still_path: string(data, "still_path"),
            vote_average: float(data, "vote_average"),
            vote_count: int(data, "vote_count"),
            absolute_number: None,
            provider_episode_id: None,
        }
    }

    pub(crate) fn from_tvdb(data: &Value, preferred: &[String]) -> Self {
        let translations = data.get("translations");
        let pick = |key: &str, field: &str| {
            translations.and_then(|t| select_translation(t.get(key), field, preferred))
        };
        Self {
            season_number: int(data, "seasonNumber"),
            episode_number: int(data, "number"),
            name: pick("nameTranslations", "name").or_else(|| string(data, "name")),
            overview: pick("overviewTranslations", "overview").or_else(|| string(data, "overview")),
            air_date: str_at(data, "aired").and_then(date),
            runtime: int(data, "runtime"),
            still_path: string(data, "image"),
            vote_average: None,
            vote_count: None,
            absolute_number: int(data, "absoluteNumber"),
            provider_episode_id: id_opt(data.get("id")).filter(|s| !s.is_empty()),
        }
    }
}

/// A season with its episodes (`SeasonData`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SeasonData {
    pub season_number: Option<i64>,
    pub name: Option<String>,
    pub overview: Option<String>,
    pub air_date: Option<String>,
    pub poster_path: Option<String>,
    pub episode_count: usize,
    pub episodes: Vec<EpisodeData>,
}

impl SeasonData {
    /// `SeasonData.from_api_response/1` (TMDB).
    pub fn from_api(data: &Value) -> Self {
        let episodes = list(data.get("episodes"));
        Self {
            season_number: int(data, "season_number"),
            name: string(data, "name"),
            overview: string(data, "overview"),
            air_date: str_at(data, "air_date").and_then(date),
            poster_path: string(data, "poster_path"),
            episode_count: episodes.len(),
            episodes: episodes.into_iter().map(EpisodeData::from_api).collect(),
        }
    }

    /// `SeasonData.from_tvdb_response/2`.
    pub(crate) fn from_tvdb(data: &Value, preferred: &[String]) -> Self {
        let episodes = list(data.get("episodes"));
        let translations = data.get("translations").filter(|t| t.is_object());
        let pick = |key: &str, field: &str| {
            translations.and_then(|t| select_translation(t.get(key), field, preferred))
        };
        let number = int(data, "number");
        Self {
            season_number: number,
            name: pick("nameTranslations", "name")
                .or_else(|| string(data, "name"))
                .or_else(|| Some(season_label(number))),
            overview: pick("overviewTranslations", "overview").or_else(|| string(data, "overview")),
            air_date: None,
            poster_path: string(data, "image"),
            episode_count: episodes.len(),
            episodes: episodes
                .into_iter()
                .map(|e| EpisodeData::from_tvdb(e, preferred))
                .collect(),
        }
    }
}

/// `"Season #{n}"`, with Elixir's empty interpolation of nil.
pub(crate) fn season_label(number: Option<i64>) -> String {
    format!(
        "Season {}",
        number.map(|n| n.to_string()).unwrap_or_default()
    )
}

/// One image (`ImageData`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ImageData {
    pub file_path: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub aspect_ratio: Option<f64>,
    pub vote_average: Option<f64>,
    pub vote_count: Option<i64>,
    pub language: Option<String>,
}

impl ImageData {
    fn from_api(data: &Value) -> Self {
        Self {
            file_path: string(data, "file_path"),
            width: int(data, "width"),
            height: int(data, "height"),
            aspect_ratio: float(data, "aspect_ratio"),
            vote_average: float(data, "vote_average"),
            vote_count: int(data, "vote_count"),
            language: string(data, "iso_639_1").or_else(|| string(data, "language")),
        }
    }
}

/// Posters, backdrops and logos (`ImagesResponse`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ImagesResponse {
    pub posters: Vec<ImageData>,
    pub backdrops: Vec<ImageData>,
    pub logos: Vec<ImageData>,
}

impl ImagesResponse {
    /// `ImagesResponse.from_api_response/1`: all three keys or nothing.
    pub fn from_api(data: &Value) -> Self {
        let (Some(p), Some(b), Some(l)) = (
            data.get("posters"),
            data.get("backdrops"),
            data.get("logos"),
        ) else {
            return Self::default();
        };
        let parse = |v: &Value| list(Some(v)).into_iter().map(ImageData::from_api).collect();
        Self {
            posters: parse(p),
            backdrops: parse(b),
            logos: parse(l),
        }
    }

    /// TVDB artworks: type 2 (`poster`) and 3 (`background`) only.
    pub(crate) fn from_tvdb_artworks(artworks: Option<&Value>) -> Self {
        let mut out = Self::default();
        for artwork in list(artworks) {
            let image = ImageData {
                file_path: string(artwork, "image").or_else(|| string(artwork, "url")),
                width: int(artwork, "width"),
                height: int(artwork, "height"),
                aspect_ratio: None,
                vote_average: None,
                vote_count: None,
                language: string(artwork, "language"),
            };
            match tvdb_artwork_type(artwork.get("type")).as_deref() {
                Some("poster") => out.posters.push(image),
                Some("background") => out.backdrops.push(image),
                _ => {}
            }
        }
        out
    }
}

/// TVDB's artwork type: a name, a `{"name": _}` map or an integer id.
pub(crate) fn tvdb_artwork_type(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.get("name").and_then(Value::as_str).map(str::to_owned),
        Value::Number(n) => match n.as_i64()? {
            1 => Some("banner".to_owned()),
            2 => Some("poster".to_owned()),
            3 => Some("background".to_owned()),
            _ => None,
        },
        _ => None,
    }
}

/// One member movie of a franchise (`CollectionPart`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CollectionPart {
    pub provider_id: String,
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub overview: Option<String>,
    pub release_date: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub vote_average: Option<f64>,
}

/// A TMDB movie collection (franchise) and its members (`Collection`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Collection {
    pub provider_id: String,
    pub name: Option<String>,
    pub overview: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub parts: Vec<CollectionPart>,
}

impl Collection {
    pub fn from_api(data: &Value) -> Self {
        Self {
            provider_id: id_string(data.get("id")),
            name: string(data, "name"),
            overview: string(data, "overview"),
            poster_path: string(data, "poster_path"),
            backdrop_path: string(data, "backdrop_path"),
            parts: list(data.get("parts"))
                .into_iter()
                .map(|p| CollectionPart {
                    provider_id: id_string(p.get("id")),
                    title: string(p, "title").or_else(|| string(p, "name")),
                    original_title: string(p, "original_title"),
                    overview: string(p, "overview"),
                    release_date: str_at(p, "release_date").and_then(date),
                    poster_path: string(p, "poster_path"),
                    backdrop_path: string(p, "backdrop_path"),
                    vote_average: float(p, "vote_average"),
                })
                .collect(),
        }
    }
}

/// TMDB's recommendations and similar titles (`RecommendationPools`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct RecommendationPools {
    pub recommendations: Vec<SearchResult>,
    pub similar: Vec<SearchResult>,
}

/// A streaming service TMDB lists for a region (`WatchProvider`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct WatchProvider {
    pub id: i64,
    pub name: String,
    pub logo_path: Option<String>,
    pub display_priority: i64,
}

impl WatchProvider {
    /// `WatchProvider.from_api/2`; `None` without a positive id and a name.
    pub fn from_api(data: &Value, region: &str) -> Option<Self> {
        let id = int(data, "provider_id").filter(|id| *id > 0)?;
        let name = string(data, "provider_name").filter(|n| !n.is_empty())?;
        let display_priority = data
            .get("display_priorities")
            .and_then(|p| p.get(region))
            .and_then(Value::as_i64)
            .or_else(|| int(data, "display_priority"))
            .unwrap_or(9_999);
        Some(Self {
            id,
            name,
            logo_path: string(data, "logo_path"),
            display_priority,
        })
    }
}

/// A TMDB genre.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Genre {
    pub id: Option<i64>,
    pub name: Option<String>,
}

/// One page of a curated list or a discover query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ResultsPage {
    pub results: Vec<SearchResult>,
    pub page: u32,
    pub total_pages: u32,
}

/// The relay's curated lists (`fetch_curated_list/2`'s `list_type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CuratedList {
    Trending,
    Popular,
    Upcoming,
    NowPlaying,
    OnTheAir,
    AiringToday,
}

impl CuratedList {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trending => "trending",
            Self::Popular => "popular",
            Self::Upcoming => "upcoming",
            Self::NowPlaying => "now_playing",
            Self::OnTheAir => "on_the_air",
            Self::AiringToday => "airing_today",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "trending" => Self::Trending,
            "popular" => Self::Popular,
            "upcoming" => Self::Upcoming,
            "now_playing" => Self::NowPlaying,
            "on_the_air" => Self::OnTheAir,
            "airing_today" => Self::AiringToday,
            _ => return None,
        })
    }

    /// The relay endpoint (`build_curated_endpoint/2`).
    pub(crate) fn endpoint(self, kind: MediaKind) -> &'static str {
        match (self, kind) {
            (Self::Trending, MediaKind::TvShow) => "/tmdb/tv/trending",
            (Self::Trending, MediaKind::Movie) => "/tmdb/movies/trending",
            (Self::Popular, MediaKind::TvShow) => "/tmdb/tv/popular",
            (Self::Popular, MediaKind::Movie) => "/tmdb/movies/popular",
            (Self::Upcoming, _) => "/tmdb/movies/upcoming",
            (Self::NowPlaying, _) => "/tmdb/movies/now_playing",
            (Self::OnTheAir, _) => "/tmdb/tv/on_the_air",
            (Self::AiringToday, _) => "/tmdb/tv/airing_today",
        }
    }
}

// --- JSON helpers, Elixir's permissive `data["key"]` reads ---

pub(crate) fn str_at<'a>(data: &'a Value, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Value::as_str)
}

pub(crate) fn string(data: &Value, key: &str) -> Option<String> {
    str_at(data, key).map(str::to_owned)
}

pub(crate) fn int(data: &Value, key: &str) -> Option<i64> {
    data.get(key).and_then(Value::as_i64)
}

pub(crate) fn float(data: &Value, key: &str) -> Option<f64> {
    data.get(key).and_then(Value::as_f64)
}

/// `List.wrap/1` on a JSON value: an array's items, nothing for null, else
/// the value alone.
pub(crate) fn wrap(value: Option<&Value>) -> Vec<&Value> {
    match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.iter().collect(),
        Some(other) => vec![other],
    }
}

/// An array's items; anything else is empty.
pub(crate) fn list(value: Option<&Value>) -> Vec<&Value> {
    value
        .and_then(Value::as_array)
        .map(|a| a.iter().collect())
        .unwrap_or_default()
}

fn strings(value: Option<&Value>) -> Vec<String> {
    wrap(value)
        .into_iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

fn names(value: Option<&Value>, key: &str) -> Vec<String> {
    list(value)
        .into_iter()
        .filter_map(|v| string(v, key))
        .collect()
}

/// `to_string(data["id"])`: `""` for a missing id.
pub(crate) fn id_string(value: Option<&Value>) -> String {
    id_opt(value).unwrap_or_default()
}

pub(crate) fn id_opt(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn present(value: Option<&str>) -> Option<String> {
    value.filter(|s| !s.is_empty()).map(str::to_owned)
}

fn external_int(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => n.as_i64().filter(|id| *id > 0),
        Value::String(s) => s.parse::<i64>().ok().filter(|id| *id > 0),
        _ => None,
    }
}

/// The year of a `YYYY-...` date: the part before the first `-`, wholly an
/// integer.
pub(crate) fn year_of(date: &str) -> Option<i32> {
    date.split('-').next()?.parse().ok()
}

/// An ISO date, validated, as `YYYY-MM-DD`.
pub(crate) fn date(s: &str) -> Option<String> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .map(|d| d.format("%Y-%m-%d").to_string())
}

/// `LanguageCode.select_translation/3`: the first preferred language with a
/// non-blank `field`.
pub(crate) fn select_translation(
    translations: Option<&Value>,
    field: &str,
    preferred: &[String],
) -> Option<String> {
    let translations = translations?.as_array()?;
    preferred.iter().find_map(|code| {
        translations
            .iter()
            .find(|t| str_at(t, "language") == Some(code.as_str()))
            .and_then(|t| present(str_at(t, field)))
    })
}

/// A JSON object as a map, for building TMDB-shaped values.
pub(crate) fn object(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(
        pairs
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect::<Map<String, Value>>(),
    )
}

/// A TMDB person with their filmography split into movies and TV, best-known
/// first (`Mydia.Metadata.Structs.Person`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Person {
    pub tmdb_id: i64,
    pub name: String,
    pub biography: Option<String>,
    pub birthday: Option<String>,
    pub place_of_birth: Option<String>,
    pub known_for_department: Option<String>,
    pub profile_path: Option<String>,
    pub movie_credits: Vec<PersonCredit>,
    pub tv_credits: Vec<PersonCredit>,
}

const EXCLUDED_TV_GENRES: [i64; 2] = [10767, 10763];
const CHARACTER_SEPARATOR: &str = " / ";

/// One title in a person's filmography (`PersonCredit`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PersonCredit {
    pub tmdb_id: i64,
    pub media_type: MediaKind,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub date: Option<String>,
    pub character: Option<String>,
    pub episode_count: Option<i64>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub overview: Option<String>,
    pub original_language: Option<String>,
    pub vote_average: Option<f64>,
    pub vote_count: Option<i64>,
    pub genre_ids: Vec<i64>,
    pub origin_country: Vec<String>,
}

/// One hit from TMDB's person search (`PersonSearchResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PersonSearchResult {
    pub tmdb_id: i64,
    pub name: String,
    pub profile_path: Option<String>,
    pub known_for_department: Option<String>,
    pub known_for: Vec<String>,
}

/// One page of TMDB people (`PersonPage`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PersonPage {
    pub results: Vec<PersonSearchResult>,
    pub page: u32,
    pub total_pages: u32,
}

impl PersonPage {
    /// Whether a later page exists (`more?/1`).
    pub fn more(&self) -> bool {
        self.page < self.total_pages
    }
}

fn blank_to_nil(value: Option<String>) -> Option<String> {
    value.filter(|s| !s.trim().is_empty())
}

impl PersonCredit {
    /// `PersonCredit.from_api_response/1`: entries without an id, a usable
    /// media type or a title are `None`.
    pub fn from_api(data: &Value) -> Option<Self> {
        let tmdb_id = data.get("id")?.as_i64()?;
        let media_type = match str_at(data, "media_type")? {
            "movie" => MediaKind::Movie,
            "tv" => MediaKind::TvShow,
            _ => return None,
        };
        let title = match media_type {
            MediaKind::Movie => string(data, "title"),
            MediaKind::TvShow => string(data, "name"),
        };
        let title = title.filter(|s| !s.is_empty())?;
        let date_key = match media_type {
            MediaKind::Movie => "release_date",
            MediaKind::TvShow => "first_air_date",
        };
        let release_date = str_at(data, date_key).and_then(date);
        let year = release_date.as_deref().and_then(year_of);
        let character = string(data, "character").filter(|s| !s.is_empty());
        Some(Self {
            tmdb_id,
            media_type,
            title: Some(title),
            year,
            date: release_date,
            character,
            episode_count: int(data, "episode_count"),
            poster_path: string(data, "poster_path"),
            backdrop_path: string(data, "backdrop_path"),
            overview: string(data, "overview"),
            original_language: string(data, "original_language"),
            vote_average: float(data, "vote_average"),
            vote_count: int(data, "vote_count"),
            genre_ids: wrap(data.get("genre_ids"))
                .into_iter()
                .filter_map(Value::as_i64)
                .collect(),
            origin_country: strings(data.get("origin_country")),
        })
    }

    /// `PersonCredit.to_search_result/1`: the title as the regular remote
    /// filter and library-status enrichment see it.
    pub fn to_search_result(&self) -> SearchResult {
        let iso = self.date.clone();
        let movie = self.media_type == MediaKind::Movie;
        SearchResult {
            provider_id: self.tmdb_id.to_string(),
            provider: Provider::Tmdb,
            media_type: self.media_type,
            title: self.title.clone(),
            name: None,
            original_title: None,
            original_name: None,
            year: self.year,
            release_date: if movie { iso.clone() } else { None },
            first_air_date: if movie { None } else { iso },
            poster_path: self.poster_path.clone(),
            backdrop_path: self.backdrop_path.clone(),
            id: Some(self.tmdb_id),
            imdb_id: None,
            overview: self.overview.clone(),
            popularity: None,
            vote_average: self.vote_average,
            vote_count: self.vote_count,
            original_language: self.original_language.clone(),
            content_rating: None,
            genre_ids: self.genre_ids.clone(),
            origin_country: self.origin_country.clone(),
        }
    }
}

fn excluded_credit(credit: &PersonCredit) -> bool {
    credit.media_type == MediaKind::TvShow
        && credit
            .genre_ids
            .iter()
            .any(|id| EXCLUDED_TV_GENRES.contains(id))
}

fn sum_counts(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (None, other) | (other, None) => other,
        (Some(a), Some(b)) => Some(a + b),
    }
}

fn merge_credit(existing: &mut PersonCredit, credit: &PersonCredit) {
    let mut characters: Vec<String> = existing
        .character
        .iter()
        .chain(credit.character.iter())
        .flat_map(|text| text.split(CHARACTER_SEPARATOR).map(str::to_owned))
        .collect();
    let mut seen = std::collections::HashSet::new();
    characters.retain(|c| seen.insert(c.clone()));
    existing.character = if characters.is_empty() {
        None
    } else {
        Some(characters.join(CHARACTER_SEPARATOR))
    };
    existing.episode_count = sum_counts(existing.episode_count, credit.episode_count);
}

fn merge_repeats(credits: Vec<PersonCredit>) -> Vec<PersonCredit> {
    let mut order: Vec<(MediaKind, i64)> = Vec::new();
    let mut by_key: std::collections::HashMap<(MediaKind, i64), PersonCredit> =
        std::collections::HashMap::new();
    for credit in credits {
        let key = (credit.media_type, credit.tmdb_id);
        if let Some(existing) = by_key.get_mut(&key) {
            merge_credit(existing, &credit);
        } else {
            order.push(key);
            by_key.insert(key, credit);
        }
    }
    order
        .into_iter()
        .filter_map(|key| by_key.remove(&key))
        .collect()
}

fn credit_sort_key(credit: &PersonCredit, today: NaiveDate) -> (bool, i64, i32) {
    let parsed = credit
        .date
        .as_deref()
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
    let released = parsed.is_some_and(|d| d <= today);
    let count = credit.vote_count.unwrap_or(0);
    let rank = parsed.map_or(-1, |d| d.num_days_from_ce());
    (released, count, rank)
}

fn sort_credits(credits: Vec<PersonCredit>, today: NaiveDate) -> Vec<PersonCredit> {
    let mut credits = credits;
    credits.sort_by_key(|credit| std::cmp::Reverse(credit_sort_key(credit, today)));
    credits
}

impl Person {
    /// `Person.from_api_response/1`: builds a person from a raw TMDB
    /// `/person/{id}` response fetched with `combined_credits`.
    pub fn from_api_response(data: &Value) -> Option<Self> {
        let tmdb_id = data.get("id")?.as_i64()?;
        let cast = data
            .pointer("/combined_credits/cast")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let credits: Vec<PersonCredit> = cast
            .iter()
            .filter_map(PersonCredit::from_api)
            .filter(|credit| !excluded_credit(credit))
            .collect();
        let credits = merge_repeats(credits);
        let (movies, shows): (Vec<PersonCredit>, Vec<PersonCredit>) = credits
            .into_iter()
            .partition(|credit| credit.media_type == MediaKind::Movie);
        let today = chrono::Utc::now().date_naive();
        Some(Self {
            tmdb_id,
            name: string(data, "name").unwrap_or_default(),
            biography: blank_to_nil(string(data, "biography")),
            birthday: str_at(data, "birthday").and_then(date),
            place_of_birth: blank_to_nil(string(data, "place_of_birth")),
            known_for_department: string(data, "known_for_department"),
            profile_path: string(data, "profile_path"),
            movie_credits: sort_credits(movies, today),
            tv_credits: sort_credits(shows, today),
        })
    }
}

fn known_for_titles(items: Option<&Value>) -> Vec<String> {
    let Some(items) = items.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| string(item, "title").or_else(|| string(item, "name")))
        .filter(|title| !title.is_empty())
        .collect()
}

impl PersonSearchResult {
    /// `PersonSearchResult.from_api_response/1`.
    pub fn from_api(data: &Value) -> Option<Self> {
        let tmdb_id = data.get("id")?.as_i64()?;
        Some(Self {
            tmdb_id,
            name: string(data, "name").unwrap_or_default(),
            profile_path: string(data, "profile_path"),
            known_for_department: string(data, "known_for_department"),
            known_for: known_for_titles(data.get("known_for")),
        })
    }
}

/// `People.parse_results/1`: integer ids only, adult entries always dropped.
pub(crate) fn person_search_results(value: Option<&Value>) -> Vec<PersonSearchResult> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter(|item| item.get("id").and_then(Value::as_i64).is_some())
        .filter(|item| item.get("adult").and_then(Value::as_bool) != Some(true))
        .filter_map(PersonSearchResult::from_api)
        .collect()
}

/// `People.positive_integer/2`.
pub(crate) fn positive_page(value: Option<&Value>, default: u32) -> u32 {
    value
        .and_then(Value::as_i64)
        .filter(|n| *n > 0)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(default)
}

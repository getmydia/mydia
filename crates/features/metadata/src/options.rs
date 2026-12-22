//! Options of the service calls (Elixir's keyword lists). `None` means the
//! Elixir default; a `language` of `None` is the configured
//! `metadata.language`.

use serde::{Deserialize, Serialize};

use crate::types::{MediaKind, Provider};

/// `search/3` options.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchOptions {
    /// `None` searches TMDB movies. `TvShow` searches TVDB unless
    /// `provider` is TMDB.
    pub media_type: Option<MediaKind>,
    pub year: Option<i32>,
    pub language: Option<String>,
    /// Default 1.
    pub page: Option<u32>,
    /// Per-library TV routing: `Some(Tmdb)` forces TMDB for shows.
    pub provider: Option<Provider>,
    pub include_adult: bool,
}

/// A TVDB season ordering (`Mydia.Media.SeasonOrder`).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SeasonOrder {
    #[default]
    Official,
    Dvd,
    Absolute,
}

impl SeasonOrder {
    /// `SeasonOrder.tvdb_type/1`.
    pub fn tvdb_type(self) -> &'static str {
        match self {
            Self::Official => "official",
            Self::Dvd => "dvd",
            Self::Absolute => "absolute",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "official" => Some(Self::Official),
            "dvd" => Some(Self::Dvd),
            "absolute" => Some(Self::Absolute),
            _ => None,
        }
    }
}

/// `fetch_by_ref/3` options.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchOptions {
    /// Required to fetch a TMDB show; a TMDB ref without one is fetched as
    /// a movie unless the id is known to be a show. TVDB defaults to a show.
    pub media_type: Option<MediaKind>,
    pub language: Option<String>,
    /// TMDB `append_to_response` resources. `None` is `credits`,
    /// `alternative_titles`, `videos`, `external_ids`; the certification
    /// resource is always added. Use
    /// [`default_append_to_response`](crate::default_append_to_response)
    /// for a full-detail fetch.
    pub append_to_response: Option<Vec<String>>,
    /// TVDB's season grouping; official by default.
    pub season_order: Option<SeasonOrder>,
}

/// `fetch_season_by_ref/4` options.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeasonOptions {
    pub language: Option<String>,
    /// Required when the series ref is TVDB: TVDB addresses a season by its
    /// own id.
    pub tvdb_season_id: Option<i64>,
    /// The show's original language, the second choice for TVDB
    /// translations.
    pub original_language: Option<String>,
}

/// `fetch_images_by_ref/3` options (TMDB only; TVDB has none).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageOptions {
    /// Default movie.
    pub media_type: Option<MediaKind>,
    pub language: Option<String>,
    pub include_image_language: Option<String>,
}

/// `discover/2` options, passed to TMDB's `/discover` as given. Every field
/// is part of the cache key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoverOptions {
    /// Comma-separated genre ids (AND), `with_genres`.
    pub genres: Option<String>,
    pub without_genres: Option<String>,
    pub original_language: Option<String>,
    pub year: Option<i32>,
    /// `vote_average.gte`.
    pub min_rating: Option<String>,
    /// `vote_count.gte`.
    pub min_votes: Option<String>,
    /// Default `popularity.desc`.
    pub sort_by: Option<String>,
    /// Default 1.
    pub page: Option<u32>,
    pub certification_country: Option<String>,
    pub certification_lte: Option<String>,
    /// With a region, a movie's release window is that region's.
    pub region: Option<String>,
    pub with_release_type: Option<String>,
    /// `YYYY-MM-DD`.
    pub release_date_gte: Option<String>,
    pub release_date_lte: Option<String>,
    pub watch_region: Option<String>,
    pub with_watch_providers: Option<String>,
    pub with_watch_monetization_types: Option<String>,
}

impl DiscoverOptions {
    /// `@discover_cache_fields`, joined with `:` (absent is empty).
    pub(crate) fn cache_key(&self, kind: MediaKind) -> String {
        let fields: [Option<String>; 17] = [
            self.genres.clone(),
            self.without_genres.clone(),
            self.original_language.clone(),
            self.year.map(|y| y.to_string()),
            self.min_rating.clone(),
            self.min_votes.clone(),
            Some(
                self.sort_by
                    .clone()
                    .unwrap_or_else(|| "popularity.desc".into()),
            ),
            Some(self.page.unwrap_or(1).to_string()),
            self.certification_country.clone(),
            self.certification_lte.clone(),
            self.region.clone(),
            self.with_release_type.clone(),
            self.release_date_gte.clone(),
            self.release_date_lte.clone(),
            self.watch_region.clone(),
            self.with_watch_providers.clone(),
            self.with_watch_monetization_types.clone(),
        ];
        let joined: Vec<String> = fields.into_iter().map(Option::unwrap_or_default).collect();
        format!("discover:{}:{}", kind.as_str(), joined.join(":"))
    }
}

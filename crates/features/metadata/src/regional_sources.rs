//! `Mydia.Metadata.RegionalSources`: what a user can watch in their home
//! country — in cinemas, coming soon, and newest on the streaming services
//! they picked.
//!
//! Every source is a TMDB `/discover` query, so Discover's rows, its See all
//! grid and the Home widget share caching, certification limits and filters.

use std::collections::HashSet;

use chrono::{Duration, NaiveDate};

use crate::error::MetadataError;
use crate::options::DiscoverOptions;
use crate::service::Metadata;
use crate::types::{MediaKind, ResultsPage, SearchResult, WatchProvider};

const IN_CINEMAS_DAYS: i64 = 42;
const COMING_SOON_DAYS: i64 = 90;
const SERVICE_MIN_VOTES: &str = "10";

/// A streaming service the user picked (`%{"id" => id, "name" => name}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionalService {
    pub id: i64,
    pub name: String,
}

impl From<&WatchProvider> for RegionalService {
    fn from(provider: &WatchProvider) -> Self {
        Self {
            id: provider.id,
            name: provider.name.clone(),
        }
    }
}

/// One Discover country row or Home chip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegionalSource {
    InCinemas,
    ComingSoon,
    Service { id: i64, name: String },
}

impl RegionalSource {
    /// Sources for a Discover row list, in display order.
    pub fn sources_for(
        country: Option<&str>,
        services: &[RegionalService],
        media_type: MediaKind,
    ) -> Vec<Self> {
        if country.is_none() {
            return Vec::new();
        }
        let mut out = Vec::new();
        if media_type == MediaKind::Movie {
            out.push(Self::InCinemas);
            out.push(Self::ComingSoon);
        }
        for service in services {
            out.push(Self::Service {
                id: service.id,
                name: service.name.clone(),
            });
        }
        out
    }

    /// Sources for the Home widget's chip row (movies and TV together).
    pub fn home_sources(country: Option<&str>, services: &[RegionalService]) -> Vec<Self> {
        Self::sources_for(country, services, MediaKind::Movie)
    }

    /// Whether a source only exists for movies.
    pub fn movies_only(&self) -> bool {
        matches!(self, Self::InCinemas | Self::ComingSoon)
    }

    /// Row and chip title.
    pub fn label(&self) -> String {
        match self {
            Self::InCinemas => "In cinemas".to_owned(),
            Self::ComingSoon => "Coming soon".to_owned(),
            Self::Service { name, .. } => format!("Latest on {name}"),
        }
    }

    /// URL-safe name for a source.
    pub fn to_param(&self) -> String {
        match self {
            Self::InCinemas => "in_cinemas".to_owned(),
            Self::ComingSoon => "coming_soon".to_owned(),
            Self::Service { id, .. } => format!("service-{id}"),
        }
    }

    /// The source in `sources` whose param is `param`, or `None`. Resolving
    /// against the user's own list means a forged or stale `service-<id>`
    /// finds nothing.
    pub fn find<'a>(sources: &'a [Self], param: &str) -> Option<&'a Self> {
        sources.iter().find(|source| source.to_param() == param)
    }

    /// Parses a URL param (`in_cinemas`, `coming_soon`, `service-<id>`).
    ///
    /// A service's name is not part of its param, so it comes back empty; the
    /// caller that needs a label looks it up among the user's services.
    pub fn from_param(param: &str) -> Option<Self> {
        match param {
            "in_cinemas" => Some(Self::InCinemas),
            "coming_soon" => Some(Self::ComingSoon),
            _ => param
                .strip_prefix("service-")
                .and_then(|id| id.parse::<i64>().ok())
                .filter(|id| *id > 0)
                .map(|id| Self::Service {
                    id,
                    name: String::new(),
                }),
        }
    }

    /// The sort a source uses when the user has not picked one.
    pub fn default_sort(&self, media_type: MediaKind) -> &'static str {
        match self {
            Self::ComingSoon => "primary_release_date.asc",
            Self::Service { .. } if media_type == MediaKind::TvShow => "first_air_date.desc",
            Self::Service { .. } => "primary_release_date.desc",
            Self::InCinemas => "popularity.desc",
        }
    }

    /// The `Metadata.discover/2` options for a source, including `sort_by`.
    pub fn opts(&self, media_type: MediaKind, country: &str, today: NaiveDate) -> DiscoverOptions {
        let iso = |date: NaiveDate| date.format("%Y-%m-%d").to_string();
        let sort_by = Some(self.default_sort(media_type).to_owned());
        match self {
            Self::InCinemas => DiscoverOptions {
                region: Some(country.to_owned()),
                with_release_type: Some("2|3".to_owned()),
                release_date_gte: Some(iso(today - Duration::days(IN_CINEMAS_DAYS))),
                release_date_lte: Some(iso(today)),
                sort_by,
                ..DiscoverOptions::default()
            },
            Self::ComingSoon => DiscoverOptions {
                region: Some(country.to_owned()),
                with_release_type: Some("2|3".to_owned()),
                release_date_gte: Some(iso(today + Duration::days(1))),
                release_date_lte: Some(iso(today + Duration::days(COMING_SOON_DAYS))),
                sort_by,
                ..DiscoverOptions::default()
            },
            Self::Service { id, .. } => DiscoverOptions {
                watch_region: Some(country.to_owned()),
                with_watch_providers: Some(id.to_string()),
                with_watch_monetization_types: Some("flatrate".to_owned()),
                release_date_lte: Some(iso(today)),
                min_votes: Some(SERVICE_MIN_VOTES.to_owned()),
                sort_by,
                ..DiscoverOptions::default()
            },
        }
    }
}

/// Narrow two lower bounds (`release_date_gte`): the later date wins. Dates
/// are ISO `YYYY-MM-DD`, so string order is date order.
fn narrower_gte(base: Option<String>, extra: Option<String>) -> Option<String> {
    match (base, extra) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (base, extra) => extra.or(base),
    }
}

/// Narrow two upper bounds (`release_date_lte`): the earlier date wins.
fn narrower_lte(base: Option<String>, extra: Option<String>) -> Option<String> {
    match (base, extra) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (base, extra) => extra.or(base),
    }
}

fn merge_options(mut base: DiscoverOptions, extra: Option<&DiscoverOptions>) -> DiscoverOptions {
    let Some(extra) = extra else {
        return base;
    };
    base.genres = extra.genres.clone().or(base.genres);
    base.without_genres = extra.without_genres.clone().or(base.without_genres);
    base.original_language = extra.original_language.clone().or(base.original_language);
    base.year = extra.year.or(base.year);
    base.min_rating = extra.min_rating.clone().or(base.min_rating);
    base.min_votes = extra.min_votes.clone().or(base.min_votes);
    base.sort_by = extra.sort_by.clone().or(base.sort_by);
    base.page = extra.page.or(base.page);
    base.certification_country = extra
        .certification_country
        .clone()
        .or(base.certification_country);
    base.certification_lte = extra.certification_lte.clone().or(base.certification_lte);
    base.region = extra.region.clone().or(base.region);
    base.with_release_type = extra.with_release_type.clone().or(base.with_release_type);
    // `build_discover_opts/1`: a user year range narrows a regional source's
    // release window, never widens it (`max` for gte, `min` for lte).
    base.release_date_gte = narrower_gte(base.release_date_gte, extra.release_date_gte.clone());
    base.release_date_lte = narrower_lte(base.release_date_lte, extra.release_date_lte.clone());
    base.watch_region = extra.watch_region.clone().or(base.watch_region);
    base.with_watch_providers = extra
        .with_watch_providers
        .clone()
        .or(base.with_watch_providers);
    base.with_watch_monetization_types = extra
        .with_watch_monetization_types
        .clone()
        .or(base.with_watch_monetization_types);
    base
}

/// Movies and TV for one source, merged newest first, failing only if both
/// fetches fail.
pub async fn fetch_mixed(
    metadata: &Metadata,
    source: &RegionalSource,
    country: &str,
    extra: Option<&DiscoverOptions>,
    today: NaiveDate,
) -> Result<Vec<SearchResult>, MetadataError> {
    if source.movies_only() {
        return fetch(metadata, source, MediaKind::Movie, country, extra, today).await;
    }
    let movie = fetch(metadata, source, MediaKind::Movie, country, extra, today).await;
    let show = fetch(metadata, source, MediaKind::TvShow, country, extra, today).await;
    let (movie, show) = match (movie, show) {
        (Err(error), Err(_)) => return Err(error),
        (movie, show) => (
            movie.ok().unwrap_or_default(),
            show.ok().unwrap_or_default(),
        ),
    };
    let mut merged: Vec<SearchResult> = movie.into_iter().chain(show).collect();
    let date_key = |item: &SearchResult| {
        item.release_date
            .clone()
            .or_else(|| item.first_air_date.clone())
            .unwrap_or_default()
    };
    merged.sort_by_key(|item| std::cmp::Reverse(date_key(item)));
    Ok(merged)
}

/// One results page of a source with the browse filters in `extra` applied
/// (the See all grid pages through it).
pub async fn fetch_page(
    metadata: &Metadata,
    source: &RegionalSource,
    media_type: MediaKind,
    country: &str,
    extra: Option<&DiscoverOptions>,
    today: NaiveDate,
) -> Result<ResultsPage, MetadataError> {
    let opts = merge_options(source.opts(media_type, country, today), extra);
    metadata.discover(media_type, &opts).await
}

/// Page 1 of a source (`RegionalSources.fetch/5`).
pub async fn fetch(
    metadata: &Metadata,
    source: &RegionalSource,
    media_type: MediaKind,
    country: &str,
    extra: Option<&DiscoverOptions>,
    today: NaiveDate,
) -> Result<Vec<SearchResult>, MetadataError> {
    Ok(
        fetch_page(metadata, source, media_type, country, extra, today)
            .await?
            .results,
    )
}

/// Services TMDB lists for a country, movie and TV lists merged by id and
/// sorted by display priority (`RegionalSources.available_services/1`).
pub async fn available_services(
    metadata: &Metadata,
    country: &str,
) -> Result<Vec<WatchProvider>, MetadataError> {
    let movie = metadata.watch_providers(MediaKind::Movie, country).await;
    let show = metadata.watch_providers(MediaKind::TvShow, country).await;
    let mut oks: Vec<Vec<WatchProvider>> = Vec::new();
    let mut first_error = None;
    for result in [movie, show] {
        match result {
            Ok(list) => oks.push(list),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    if oks.is_empty() {
        return Err(first_error
            .unwrap_or_else(|| MetadataError::Api("Could not fetch available services".into())));
    }
    let mut seen = HashSet::new();
    let mut providers: Vec<WatchProvider> = oks
        .into_iter()
        .flatten()
        .filter(|provider| seen.insert(provider.id))
        .collect();
    providers.sort_by_key(|provider| provider.display_priority);
    Ok(providers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dates(gte: Option<&str>, lte: Option<&str>) -> DiscoverOptions {
        DiscoverOptions {
            release_date_gte: gte.map(str::to_owned),
            release_date_lte: lte.map(str::to_owned),
            ..DiscoverOptions::default()
        }
    }

    #[test]
    fn user_year_range_intersects_the_source_release_window() {
        // Source: 42-day in-cinemas window; user: a tighter year on both ends.
        let source = dates(Some("2026-11-04"), Some("2026-12-16"));
        let user = dates(Some("2026-11-20"), Some("2026-12-01"));
        let merged = merge_options(source.clone(), Some(&user));
        assert_eq!(merged.release_date_gte.as_deref(), Some("2026-11-20"));
        assert_eq!(merged.release_date_lte.as_deref(), Some("2026-12-01"));

        // A user range wider than the source keeps the source's window on
        // both sides: a year filter must never widen it.
        let wide = dates(Some("2010-01-01"), Some("2029-12-31"));
        let merged = merge_options(source, Some(&wide));
        assert_eq!(merged.release_date_gte.as_deref(), Some("2026-11-04"));
        assert_eq!(merged.release_date_lte.as_deref(), Some("2026-12-16"));
    }

    #[test]
    fn only_one_bound_present_takes_whichever_side_has_it() {
        let source = dates(Some("2026-11-04"), None);
        let user = dates(None, Some("2026-12-01"));
        let merged = merge_options(source, Some(&user));
        assert_eq!(merged.release_date_gte.as_deref(), Some("2026-11-04"));
        assert_eq!(merged.release_date_lte.as_deref(), Some("2026-12-01"));

        // Only the user supplied a bound.
        let merged = merge_options(
            dates(None, None),
            Some(&dates(Some("2020-01-01"), Some("2020-12-31"))),
        );
        assert_eq!(merged.release_date_gte.as_deref(), Some("2020-01-01"));
        assert_eq!(merged.release_date_lte.as_deref(), Some("2020-12-31"));

        // Only the source supplied bounds.
        let merged = merge_options(
            dates(Some("2026-11-04"), Some("2026-12-16")),
            Some(&dates(None, None)),
        );
        assert_eq!(merged.release_date_gte.as_deref(), Some("2026-11-04"));
        assert_eq!(merged.release_date_lte.as_deref(), Some("2026-12-16"));
    }
}

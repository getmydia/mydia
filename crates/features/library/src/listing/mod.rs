//! The `/movies` and `/tv` listing: a port of Elixir's
//! `Mydia.Media.LibraryListing.snapshot/2`.

pub(crate) mod query;
pub(crate) mod sort;
pub(crate) mod status;

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use mydia_core::auth::Principal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;

pub use sort::{SortKey, fold, initial, sort_title};
pub use status::{Availability, Status};

use crate::detail::genre_names;
use crate::entities::media_items;
use crate::filter::ItemPredicate;
use crate::hooks::SectionClaims;
use crate::hooks::{ActiveDownloads, ItemKey};
use crate::{Library, LibraryError};
use query::{FileFacts, SeriesFacts};

/// `movie` or `tv_show`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = LibraryMediaKind)]
pub enum MediaKind {
    Movie,
    TvShow,
}

impl MediaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MediaKind::Movie => "movie",
            MediaKind::TvShow => "tv_show",
        }
    }
}

/// The quality filter values Elixir's listing offers, matched by height.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[schema(as = LibraryQuality)]
pub enum Quality {
    #[serde(rename = "720p")]
    P720,
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "2160p")]
    P2160,
}

impl Quality {
    pub fn parse(s: &str) -> Option<Quality> {
        match s {
            "720p" => Some(Quality::P720),
            "1080p" => Some(Quality::P1080),
            "2160p" => Some(Quality::P2160),
            _ => None,
        }
    }
}

/// What to list. Build with [`ListingQuery::new`] (or
/// [`ListingQuery::section`]) and set fields.
#[derive(Debug, Clone, PartialEq)]
pub struct ListingQuery {
    /// `None` lists movies and shows together (a section page).
    pub kind: Option<MediaKind>,
    /// A section's own rules (Elixir's `:base_query` on `/sections/:id`).
    /// When set, the viewer's exclusive sections claim nothing from this
    /// listing; when `None`, the `SectionExclusions` hook's claims are
    /// dropped (the built-in `/movies` and `/tv` pages).
    pub section: Option<ItemPredicate>,
    /// Keep what the viewer's exclusive sections claim: a picker searches the
    /// whole library, not one of its pages. Access restrictions still apply.
    pub include_claimed: bool,
    /// Search text; empty means no search.
    pub q: String,
    pub library_path_id: Option<Uuid>,
    pub progress: Option<Status>,
    pub monitored: Option<bool>,
    pub quality: Option<Quality>,
    pub sort: SortKey,
    pub offset: usize,
    /// Clamped to `1..=1000`.
    pub limit: usize,
}

impl ListingQuery {
    pub const DEFAULT_LIMIT: usize = 50;
    pub const MAX_LIMIT: usize = 1000;

    pub fn new(kind: MediaKind) -> ListingQuery {
        ListingQuery {
            kind: Some(kind),
            section: None,
            include_claimed: false,
            q: String::new(),
            library_path_id: None,
            progress: None,
            monitored: None,
            quality: None,
            sort: SortKey::TitleAsc,
            offset: 0,
            limit: Self::DEFAULT_LIMIT,
        }
    }

    /// A section page: movies and shows matching `rules`.
    pub fn section(rules: ItemPredicate) -> ListingQuery {
        ListingQuery {
            kind: None,
            section: Some(rules),
            ..ListingQuery::new(MediaKind::Movie)
        }
    }
}

/// A show's x/y episode count: of the expected episodes (aired, or already
/// on disk) in the status scope, how many have a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryEpisodeCount)]
pub struct EpisodeCount {
    pub downloaded: i64,
    pub expected: i64,
}

/// A TV show's normalized airing status (Elixir `Mydia.Media.ShowStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShowStatus {
    Continuing,
    Ended,
    Canceled,
    Upcoming,
}

impl ShowStatus {
    /// Normalizes a TMDB/TVDB status string; unknown values are `None`.
    pub fn normalize(raw: &str) -> Option<ShowStatus> {
        match raw {
            "Returning Series" | "Continuing" => Some(ShowStatus::Continuing),
            "Ended" => Some(ShowStatus::Ended),
            "Canceled" | "Cancelled" => Some(ShowStatus::Canceled),
            "In Production" | "Planned" | "Pilot" | "Upcoming" => Some(ShowStatus::Upcoming),
            _ => None,
        }
    }
}

/// One listing card.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct LibraryRow {
    pub id: Uuid,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub category: Option<String>,
    /// Whether the category was set by hand (automatic reclassification
    /// leaves it alone).
    pub category_override: bool,
    pub monitored: Option<bool>,
    /// `metadata.content_rating`.
    pub content_rating: Option<String>,
    /// `metadata.vote_average` (0-10; 0 when nobody voted).
    pub vote_average: Option<f64>,
    /// `metadata.runtime`, in minutes.
    pub runtime: Option<i64>,
    /// Genre names (`metadata.genres`).
    pub genres: Vec<String>,
    /// TV shows only.
    pub show_status: Option<ShowStatus>,
    /// The effective poster: `poster_override`, else `metadata.poster_path`.
    pub poster_path: Option<String>,
    pub status: Availability,
    /// Distinct resolutions of the item's version files and its episodes'.
    pub resolutions: Vec<String>,
    /// Bytes on disk (an episode file counts once per linked episode).
    pub total_size: i64,
    /// TV shows only.
    pub episode_count: Option<EpisodeCount>,
    /// TV shows: the latest episode air date (future ones included).
    pub last_air_date: Option<NaiveDate>,
    /// TV shows: the first episode air date after today.
    pub next_air_date: Option<NaiveDate>,
    /// When the newest content arrived, else when the item was added.
    pub added_at: DateTime<Utc>,
    /// The viewer's item-level playback progress (a movie's; shows have
    /// none), from the `WatchState` hook. `None` without a row or a hook.
    pub progress: Option<RowProgress>,
}

/// A listing row's playback progress (the poster's progress bar and its
/// Continue/Watched badge).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = LibraryProgress)]
pub struct RowProgress {
    pub position_seconds: i32,
    pub duration_seconds: Option<i32>,
    /// 0-100.
    pub completion_percentage: Option<f64>,
    pub watched: bool,
}

/// One page of the listing, with figures over every match.
#[derive(Debug, Clone, Default, PartialEq, Serialize, ToSchema)]
pub struct ListingPage {
    pub rows: Vec<LibraryRow>,
    /// Matching items.
    pub total: u64,
    /// Bytes on disk over every match.
    pub total_size: i64,
    /// First index of each initial (`#`, `a`..`z`) in the whole listing;
    /// only for the title sorts without a search.
    pub letter_offsets: BTreeMap<String, usize>,
    /// While searching: index of the first row that matched only through
    /// its overview.
    pub description_match_start: Option<usize>,
}

/// Movie and show counts a principal can see.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryCounts)]
pub struct LibraryCounts {
    pub movies: u64,
    pub tv_shows: u64,
}

/// A row with the per-item facts only sorting and search need.
pub(crate) struct Entry {
    pub row: LibraryRow,
    pub inserted_at: DateTime<Utc>,
    pub rating: f64,
    pub episode_total: Option<i64>,
    pub overview: Option<String>,
    pub alternative_titles: Vec<String>,
}

impl Library {
    /// The listing for `p`: Elixir's `LibraryListing.snapshot/2`.
    ///
    /// The type, monitored and library filters and `p`'s restrictions run in
    /// SQL; search, quality, progress and sort run in memory over every
    /// match, then the page is cut at `offset`/`limit`.
    pub async fn listing(
        &self,
        p: &Principal,
        q: ListingQuery,
    ) -> Result<ListingPage, LibraryError> {
        let today = p.today(self.clock.now());
        let claims = if q.section.is_none() && !q.include_claimed {
            self.section_claims(p).await?
        } else {
            SectionClaims::default()
        };
        let filter = query::item_filter(self.db.backend(), p, &q, &claims);
        let items = query::items(&self.db, filter.clone()).await?;
        if items.is_empty() {
            return Ok(ListingPage::default());
        }
        let ids_query = query::ids_query(filter);
        let files = query::file_facts(&self.db, &ids_query).await?;
        let item_ids: Vec<Uuid> = items.iter().map(|m| m.id.0).collect();
        let active = self.active_downloads(&item_ids).await?;
        let series = if items.iter().any(|m| m.r#type == "tv_show") {
            query::series_facts(&self.db, &ids_query, today, &active.episodes).await?
        } else {
            HashMap::new()
        };

        let entries: Vec<Entry> = items
            .into_iter()
            .map(|m| to_entry(m, &files, &series, &active.items, today))
            .collect();
        let entries = filter_quality(entries, q.quality);
        let entries = match q.progress {
            Some(state) => entries
                .into_iter()
                .filter(|e| e.row.status.state == state)
                .collect(),
            None => entries,
        };
        let (mut title_rows, mut description_rows) = search(entries, &q.q);

        let mut added_at = HashMap::new();
        if q.sort.is_added() {
            let ids: Vec<Uuid> = title_rows
                .iter()
                .chain(&description_rows)
                .map(|e| e.row.id)
                .collect();
            added_at = query::added_at(&self.db, &ids).await?;
        }
        // Elixir sorts rows in database scan order, which is arbitrary; a
        // title pre-sort makes ties deterministic across pages.
        for group in [&mut title_rows, &mut description_rows] {
            if !q.sort.is_title() {
                sort::sort(group, SortKey::TitleAsc, &added_at);
            }
            sort::sort(group, q.sort, &added_at);
        }
        let description_match_start = (!description_rows.is_empty()).then_some(title_rows.len());
        let mut rows = title_rows;
        rows.append(&mut description_rows);

        let letter_offsets = if q.sort.is_title() && q.q.trim().is_empty() {
            let mut offsets = BTreeMap::new();
            for (i, e) in rows.iter().enumerate() {
                offsets.entry(initial(&e.row.title)).or_insert(i);
            }
            offsets
        } else {
            BTreeMap::new()
        };
        let total = rows.len() as u64;
        let total_size = rows.iter().map(|e| e.row.total_size).sum();

        let limit = q.limit.clamp(1, ListingQuery::MAX_LIMIT);
        let mut page: Vec<Entry> = rows.into_iter().skip(q.offset).take(limit).collect();
        if !q.sort.is_added() {
            let ids: Vec<Uuid> = page.iter().map(|e| e.row.id).collect();
            added_at = query::added_at(&self.db, &ids).await?;
        }
        for e in &mut page {
            e.row.added_at = added_at.get(&e.row.id).copied().unwrap_or(e.inserted_at);
        }
        self.put_progress(p, &mut page).await?;

        Ok(ListingPage {
            rows: page.into_iter().map(|e| e.row).collect(),
            total,
            total_size,
            letter_offsets,
            description_match_start,
        })
    }

    /// Movies and shows `p` can see (Elixir `count_movies/2` and
    /// `count_tv_shows/2`), under the same restriction as the listing.
    /// Items the viewer's exclusive sections claim are left out, as on the
    /// pages (Elixir's sidebar counts with `exclude_opts/1`).
    pub async fn counts(&self, p: &Principal) -> Result<LibraryCounts, LibraryError> {
        let claims = self.section_claims(p).await?;
        Ok(LibraryCounts {
            movies: query::count(&self.db, p, MediaKind::Movie, &claims).await?,
            tv_shows: query::count(&self.db, p, MediaKind::TvShow, &claims).await?,
        })
    }

    /// What `p`'s exclusive sections claim from the built-in listings
    /// (nothing without the `SectionExclusions` hook).
    pub async fn section_claims(&self, p: &Principal) -> Result<SectionClaims, LibraryError> {
        match &self.sections {
            Some(hook) => hook.claims(p).await.map_err(LibraryError::Sections),
            None => Ok(SectionClaims::default()),
        }
    }

    /// `put_progress/2`: only for rows about to render, keyed by the item
    /// (`playback_progress.media_item_id`), so shows never have any.
    async fn put_progress(&self, p: &Principal, page: &mut [Entry]) -> Result<(), LibraryError> {
        let Some(hook) = &self.watch else {
            return Ok(());
        };
        if page.is_empty() {
            return Ok(());
        }
        let keys: Vec<ItemKey> = page.iter().map(|e| ItemKey::Movie(e.row.id)).collect();
        let rows = hook
            .progress(p, &keys)
            .await
            .map_err(LibraryError::WatchState)?;
        for e in page {
            e.row.progress = rows.get(&ItemKey::Movie(e.row.id)).map(|r| RowProgress {
                position_seconds: r.position_seconds,
                duration_seconds: r.duration_seconds,
                completion_percentage: r.completion_percentage,
                watched: r.watched,
            });
        }
        Ok(())
    }

    pub(crate) async fn active_downloads(
        &self,
        item_ids: &[Uuid],
    ) -> Result<ActiveDownloads, LibraryError> {
        match &self.activity {
            Some(hook) => hook
                .active(item_ids)
                .await
                .map_err(LibraryError::DownloadActivity),
            None => Ok(ActiveDownloads::default()),
        }
    }
}

/// The metadata fields the listing reads, from the stored JSON text.
#[derive(Default)]
struct Meta {
    overview: Option<String>,
    release_date: Option<NaiveDate>,
    vote_average: Option<f64>,
    runtime: Option<i64>,
    genres: Vec<String>,
    content_rating: Option<String>,
    poster_path: Option<String>,
    status: Option<String>,
    alternative_titles: Vec<String>,
}

impl Meta {
    fn parse(text: Option<&str>) -> Meta {
        let Some(Value::Object(map)) = text.and_then(|t| serde_json::from_str(t).ok()) else {
            return Meta::default();
        };
        let string = |k: &str| map.get(k).and_then(Value::as_str).map(str::to_owned);
        Meta {
            overview: string("overview"),
            release_date: map
                .get("release_date")
                .and_then(Value::as_str)
                .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()),
            vote_average: map.get("vote_average").and_then(Value::as_f64),
            runtime: map.get("runtime").and_then(Value::as_i64),
            genres: map
                .get("genres")
                .and_then(Value::as_array)
                .map(|genres| genre_names(genres))
                .unwrap_or_default(),
            content_rating: string("content_rating"),
            poster_path: string("poster_path"),
            status: string("status"),
            alternative_titles: map
                .get("alternative_titles")
                .and_then(Value::as_array)
                .map(|titles| {
                    titles
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}

fn to_entry(
    m: media_items::Model,
    files: &HashMap<Uuid, FileFacts>,
    series: &HashMap<Uuid, SeriesFacts>,
    downloading: &HashSet<Uuid>,
    today: NaiveDate,
) -> Entry {
    let id = m.id.0;
    let meta = Meta::parse(m.metadata.as_deref());
    let file = files.get(&id).cloned().unwrap_or_default();
    let is_show = m.r#type == "tv_show";
    let monitored = m.monitored.unwrap_or(false);
    let (status, episode_count, episode_total, last_air_date, next_air_date) = if is_show {
        let facts = series.get(&id).copied().unwrap_or_default();
        let (status, scope) = status::for_series(facts.all, facts.monitored, monitored);
        (
            status,
            Some(EpisodeCount {
                downloaded: scope.downloaded,
                expected: scope.expected,
            }),
            Some(facts.all.total),
            facts.last_air_date,
            facts.next_air_date,
        )
    } else {
        let status = status::for_movie(
            file.file_count,
            downloading.contains(&id),
            meta.release_date,
            monitored,
            today,
        );
        (status, None, None, None, None)
    };
    let inserted_at = m.inserted_at.get();
    Entry {
        row: LibraryRow {
            id,
            title: m.title,
            original_title: m.original_title,
            year: m.year,
            category: m.category,
            category_override: m.category_override,
            monitored: m.monitored,
            content_rating: meta.content_rating,
            vote_average: meta.vote_average,
            runtime: meta.runtime,
            genres: meta.genres,
            show_status: if is_show {
                meta.status.as_deref().and_then(ShowStatus::normalize)
            } else {
                None
            },
            poster_path: m.poster_override.or(meta.poster_path),
            status,
            resolutions: file.resolutions,
            total_size: file.total_size,
            episode_count,
            last_air_date,
            next_air_date,
            added_at: inserted_at,
            progress: None,
        },
        inserted_at,
        rating: meta.vote_average.unwrap_or(0.0),
        episode_total,
        overview: meta.overview,
        alternative_titles: meta.alternative_titles,
    }
}

/// Elixir `FileRanking.resolution_pixels/1`: vertical pixels of a stored
/// resolution, 0 when unparseable.
pub(crate) fn resolution_pixels(resolution: &str) -> u32 {
    let key = resolution.trim().to_lowercase();
    let named = match key.as_str() {
        "8k" | "4320p" => Some(4320),
        "4k" | "uhd" | "2160p" => Some(2160),
        "2k" | "qhd" | "1440p" => Some(1440),
        "fhd" | "1080p" => Some(1080),
        "hd" | "720p" => Some(720),
        "576p" => Some(576),
        "540p" => Some(540),
        "sd" | "480p" => Some(480),
        "360p" => Some(360),
        _ => None,
    };
    if let Some(px) = named {
        return px;
    }
    // `~r/(\d+)[pi]?$/`: trailing digits, optionally followed by p or i.
    let body = key
        .strip_suffix('p')
        .or_else(|| key.strip_suffix('i'))
        .unwrap_or(&key);
    let digits: String = body
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    digits.parse().unwrap_or(0)
}

/// Keeps rows with a file of the wanted height, matched by height rather
/// than by string ("4K" and "2160p" are both 2160).
fn filter_quality(entries: Vec<Entry>, quality: Option<Quality>) -> Vec<Entry> {
    let Some(quality) = quality else {
        return entries;
    };
    let wanted = match quality {
        Quality::P720 => 720,
        Quality::P1080 => 1080,
        Quality::P2160 => 2160,
    };
    entries
        .into_iter()
        .filter(|e| {
            e.row
                .resolutions
                .iter()
                .any(|r| resolution_pixels(r) == wanted)
        })
        .collect()
}

/// Splits rows into title matches (any of its titles, or the year) and
/// overview-only matches, dropping the rest. Case-insensitive substring
/// match. An empty query matches everything as titles.
fn search(entries: Vec<Entry>, query: &str) -> (Vec<Entry>, Vec<Entry>) {
    if query.is_empty() {
        return (entries, Vec::new());
    }
    let query = query.to_lowercase();
    let contains = |text: Option<&str>| text.is_some_and(|t| t.to_lowercase().contains(&query));
    let mut title = Vec::new();
    let mut description = Vec::new();
    for e in entries {
        let year = e.row.year.map(|y| y.to_string());
        if contains(Some(&e.row.title))
            || contains(e.row.original_title.as_deref())
            || contains(year.as_deref())
            || e.alternative_titles.iter().any(|t| contains(Some(t)))
        {
            title.push(e);
        } else if contains(e.overview.as_deref()) {
            description.push(e);
        }
    }
    (title, description)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution_pixels_matches_file_ranking() {
        assert_eq!(resolution_pixels("4K"), 2160);
        assert_eq!(resolution_pixels(" UHD "), 2160);
        assert_eq!(resolution_pixels("1080i"), 1080);
        assert_eq!(resolution_pixels("1920x1080"), 1080);
        assert_eq!(resolution_pixels("720p"), 720);
        assert_eq!(resolution_pixels("weird"), 0);
        assert_eq!(resolution_pixels(""), 0);
    }

    #[test]
    fn metadata_fields_are_read_leniently() {
        let m = Meta::parse(Some(
            r#"{"overview":"x","release_date":"2026-01-02","vote_average":7,"status":"Ended"}"#,
        ));
        assert_eq!(m.overview.as_deref(), Some("x"));
        assert_eq!(
            m.release_date.map(|d| d.to_string()).as_deref(),
            Some("2026-01-02")
        );
        assert_eq!(m.vote_average, Some(7.0));
        assert_eq!(
            m.status.as_deref().and_then(ShowStatus::normalize),
            Some(ShowStatus::Ended)
        );
        assert!(Meta::parse(Some("not json")).overview.is_none());
        assert!(
            Meta::parse(Some(r#"{"release_date":"soon"}"#))
                .release_date
                .is_none()
        );
    }
}

//! [`Metadata`], the slice's service API (`Mydia.Metadata`): cached relay
//! lookups with Elixir's cache keys and TTLs, and the Discover ignore list.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::TimeDelta;
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_http::AppState;
use mydia_net::{Client, Egress};
use tokio::sync::Semaphore;

use crate::cache::{Cache, IdRegistry};
use crate::error::MetadataError;
use crate::options::{
    DiscoverOptions, FetchOptions, ImageOptions, SearchOptions, SeasonOptions, SeasonOrder,
};
use crate::relay::{MAX_RETRIES, Relay};
use crate::settings;
use crate::types::{
    Collection, CuratedList, Genre, ImagesResponse, MediaKind, MediaMetadata, Provider,
    RecommendationPools, Ref, ResultsPage, SearchResult, SeasonData, WatchProvider,
};

/// Resources shared by every full-detail fetch.
const SHARED_APPEND: [&str; 7] = [
    "credits",
    "images",
    "videos",
    "keywords",
    "recommendations",
    "external_ids",
    "alternative_titles",
];

/// `Metadata.default_append_to_response/1`: the `append_to_response` of a
/// full-detail fetch (match, refresh, provider switch).
pub fn default_append_to_response(kind: MediaKind) -> Vec<String> {
    let rating = match kind {
        MediaKind::Movie => "release_dates",
        MediaKind::TvShow => "content_ratings",
    };
    SHARED_APPEND
        .iter()
        .chain(std::iter::once(&rating))
        .map(|s| (*s).to_owned())
        .collect()
}

/// One episode of a TVDB ordering (`fetch_ordering_episodes/4`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderingEpisode {
    pub provider_episode_id: Option<String>,
    pub season_number: Option<i64>,
    pub episode_number: i64,
}

/// The metadata service. Cheap to clone; clones share the cache.
///
/// Each call reads `metadata.language` and `METADATA_RELAY_URL` from the
/// current config, so a settings change applies to the next call.
#[derive(Clone)]
pub struct Metadata {
    pub(crate) db: Db,
    clock: Arc<dyn Clock>,
    config: ConfigHandle,
    net: Client,
    pub(crate) cache: Cache,
    /// Permits for the player's uncached recommendation lookups.
    pub(crate) recommendation_lookups: Arc<Semaphore>,
    registry: IdRegistry,
    retry_backoff_scale: f64,
}

/// How many uncached recommendation lookups the player may have running. A
/// lookup outlives the request that started it, for minutes when the relay
/// does not answer.
const RECOMMENDATION_LOOKUPS: usize = 4;

fn recommendations_key(tmdb_id: i64, kind: MediaKind, language: &str) -> String {
    format!(
        "recommendations:v2:metadata_relay:{tmdb_id}:{}:{language}",
        kind.as_str()
    )
}

impl std::fmt::Debug for Metadata {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Metadata").finish_non_exhaustive()
    }
}

impl Metadata {
    /// A service with its own cache. The server builds one in `provide` and
    /// shares it through `Services`; use [`Metadata::from_state`] there.
    pub fn new(db: Db, clock: Arc<dyn Clock>, config: ConfigHandle) -> Self {
        let net = Client::for_category(Egress::Metadata, &config.current());
        Self {
            db,
            cache: Cache::new(clock.clone()),
            recommendation_lookups: Arc::new(Semaphore::new(RECOMMENDATION_LOOKUPS)),
            clock,
            config,
            net,
            registry: IdRegistry::default(),
            retry_backoff_scale: 1.0,
        }
    }

    /// The server's shared service, else a fresh one (tests without the
    /// feature).
    pub fn from_state(state: &AppState) -> Self {
        state.services.get::<Self>().map_or_else(
            || Self::new(state.db.clone(), state.clock.clone(), state.config.clone()),
            |m| (*m).clone(),
        )
    }

    fn relay(&self) -> Relay {
        let config = self.config.current();
        Relay {
            net: self.net.clone(),
            base: settings::relay_url(&config),
            language: settings::language(&config),
            cache: self.cache.clone(),
            registry: self.registry.clone(),
            backoff_scale: self.retry_backoff_scale,
            max_retries: MAX_RETRIES,
        }
    }

    pub(crate) fn now(&self) -> chrono::DateTime<chrono::Utc> {
        self.clock.now()
    }

    /// An integer setting owned elsewhere (the library refresh thresholds),
    /// read through the shared config handle with its declared default.
    pub(crate) fn setting_i64(&self, def: &mydia_config::SettingDef) -> Option<i64> {
        let value = self.config.current().typed(def)?;
        value
            .as_i64()
            .or_else(|| value.as_str().and_then(|s| s.parse::<i64>().ok()))
    }

    /// `metadata_language/0`.
    pub fn language(&self) -> String {
        settings::language(&self.config.current())
    }

    /// `metadata_relay_url/0`.
    pub fn relay_url(&self) -> String {
        settings::relay_url(&self.config.current())
    }

    /// Multiplier applied to metadata relay retry delays (production is 1.0;
    /// tests pass 0 so a retry does not sleep out Req's backoff).
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn with_retry_backoff_scale(mut self, scale: f64) -> Self {
        self.retry_backoff_scale = scale;
        self
    }

    /// Drops every cached answer (`Cache.clear/0`).
    pub fn clear_cache(&self) {
        self.cache.clear();
    }

    /// Drops one cached season (`build_season_cache_key/4`), e.g. after a
    /// refresh found new episodes. `language` defaults to the configured
    /// one.
    pub fn invalidate_season(
        &self,
        series_id: i64,
        season_number: i64,
        language: Option<&str>,
        tvdb_season_id: Option<i64>,
    ) {
        let language = language.map_or_else(|| self.language(), str::to_owned);
        self.cache.delete(&format!(
            "season:{series_id}:{season_number}:{language}:{}",
            tvdb_season_id.map(|id| id.to_string()).unwrap_or_default()
        ));
    }

    /// `test_connection/1`.
    pub async fn test_connection(&self) -> Result<(), MetadataError> {
        self.relay().test_connection().await
    }

    /// `search_cached/3` (one hour). Shows search TVDB unless
    /// `opts.provider` is TMDB.
    pub async fn search(
        &self,
        query: &str,
        opts: &SearchOptions,
    ) -> Result<Vec<SearchResult>, MetadataError> {
        let relay = self.relay();
        let provider = opts.provider.map_or("metadata_relay", Provider::as_str);
        let key = format!(
            "search:{provider}:{query}:{}:{}:{}:{}",
            opts.media_type.map_or("", MediaKind::as_str),
            opts.year.map(|y| y.to_string()).unwrap_or_default(),
            opts.language.as_deref().unwrap_or(&relay.language),
            opts.page.unwrap_or(1),
        );
        self.cache
            .fetch(key, TimeDelta::hours(1), relay.search(query, opts))
            .await
    }

    /// `Metadata.search/3` (not cached): `TitleMatch` title recovery and TVDB
    /// id discovery search the relay directly rather than `search_cached/3`.
    pub(crate) async fn search_uncached(
        &self,
        query: &str,
        opts: &SearchOptions,
    ) -> Result<Vec<SearchResult>, MetadataError> {
        self.relay().search(query, opts).await
    }

    /// `fetch_by_ref_cached/3` (one hour): full metadata of a movie or show.
    /// Refreshes, episode fetches and `Media.Add` use [`Metadata::fetch_by_ref`]
    /// (uncached), as Elixir does.
    pub async fn fetch(&self, r: Ref, opts: &FetchOptions) -> Result<MediaMetadata, MetadataError> {
        let relay = self.relay();
        let mut append = opts.append_to_response.clone().unwrap_or_default();
        append.sort();
        let key = format!(
            "fetch_by_ref:{r}:{}:{}:{}:{}",
            opts.media_type.unwrap_or(MediaKind::Movie).as_str(),
            opts.language.as_deref().unwrap_or(&relay.language),
            append.join(","),
            opts.season_order.unwrap_or_default().tvdb_type(),
        );
        self.cache
            .fetch(key, TimeDelta::hours(1), relay.fetch_by_ref(r, opts))
            .await
    }

    /// `fetch_by_ref/3` (not cached): full metadata of a movie or show,
    /// straight from the relay. `Refresh.fetch/5`, `EpisodeSync` and
    /// `Media.Add` call this rather than the cached wrapper so a manual
    /// refresh inside the hour never answers from a warm cache.
    pub async fn fetch_by_ref(
        &self,
        r: Ref,
        opts: &FetchOptions,
    ) -> Result<MediaMetadata, MetadataError> {
        self.relay().fetch_by_ref(r, opts).await
    }

    /// `fetch_season_by_ref_cached/4` (24 hours): a season and its episodes.
    /// A TVDB series needs `opts.tvdb_season_id`.
    pub async fn fetch_season(
        &self,
        series: Ref,
        season_number: i64,
        opts: &SeasonOptions,
    ) -> Result<SeasonData, MetadataError> {
        if series.provider == Provider::Tvdb && opts.tvdb_season_id.is_none() {
            return Err(MetadataError::InvalidConfig(
                "A TVDB season fetch requires :tvdb_season_id; the series ref alone does not identify a season".into(),
            ));
        }
        let relay = self.relay();
        let key = format!(
            "season:{}:{season_number}:{}:{}",
            series.id,
            opts.language.as_deref().unwrap_or(&relay.language),
            opts.tvdb_season_id
                .map(|id| id.to_string())
                .unwrap_or_default(),
        );
        self.cache
            .fetch(
                key,
                TimeDelta::hours(24),
                relay.season(series, season_number, opts),
            )
            .await
    }

    /// `fetch_images_by_ref/3` (not cached). A failure is not tried again:
    /// someone is waiting for the images and can retry.
    pub async fn fetch_images(
        &self,
        r: Ref,
        opts: &ImageOptions,
    ) -> Result<ImagesResponse, MetadataError> {
        let relay = Relay {
            max_retries: 0,
            ..self.relay()
        };
        relay.images(r, opts).await
    }

    /// `fetch_collection_cached/3` (24 hours): a TMDB franchise.
    pub async fn fetch_collection(
        &self,
        collection_id: i64,
        language: Option<&str>,
    ) -> Result<Collection, MetadataError> {
        let relay = self.relay();
        let key = format!(
            "collection:metadata_relay:{collection_id}:{}",
            language.unwrap_or(&relay.language)
        );
        self.cache
            .fetch(
                key,
                TimeDelta::hours(24),
                relay.collection(collection_id, language),
            )
            .await
    }

    /// Whether [`Metadata::fetch_recommendations`] in the configured
    /// language would answer from the cache.
    pub(crate) fn has_recommendations(&self, tmdb_id: i64, kind: MediaKind) -> bool {
        let key = recommendations_key(tmdb_id, kind, &self.relay().language);
        self.cache.get::<RecommendationPools>(&key).is_some()
    }

    /// `fetch_recommendations_by_ref_cached/3` (24 hours): TMDB only.
    pub async fn fetch_recommendations(
        &self,
        tmdb_id: i64,
        kind: MediaKind,
        language: Option<&str>,
    ) -> Result<RecommendationPools, MetadataError> {
        let relay = self.relay();
        self.cache
            .fetch(
                recommendations_key(tmdb_id, kind, language.unwrap_or(&relay.language)),
                TimeDelta::hours(24),
                relay.recommendations(tmdb_id, kind, language),
            )
            .await
    }

    /// `trending_movies/0` and `trending_tv_shows/0` (one hour).
    pub async fn trending(&self, kind: MediaKind) -> Result<Vec<SearchResult>, MetadataError> {
        let relay = self.relay();
        let key = match kind {
            MediaKind::Movie => "trending_movies",
            MediaKind::TvShow => "trending_tv_shows",
        };
        self.cache
            .fetch(key.to_owned(), TimeDelta::hours(1), relay.trending(kind, 1))
            .await
    }

    /// `fetch_curated_list/2` (30 minutes).
    pub async fn curated(
        &self,
        list: CuratedList,
        kind: MediaKind,
        page: u32,
    ) -> Result<ResultsPage, MetadataError> {
        let relay = self.relay();
        let key = format!("curated:{}:{}:{page}", list.as_str(), kind.as_str());
        self.cache
            .fetch(key, TimeDelta::minutes(30), relay.curated(list, kind, page))
            .await
    }

    /// `discover/2` (15 minutes).
    pub async fn discover(
        &self,
        kind: MediaKind,
        opts: &DiscoverOptions,
    ) -> Result<ResultsPage, MetadataError> {
        let relay = self.relay();
        self.cache
            .fetch(
                opts.cache_key(kind),
                TimeDelta::minutes(15),
                relay.discover(kind, opts),
            )
            .await
    }

    /// `genres/1` (24 hours).
    pub async fn genres(&self, kind: MediaKind) -> Result<Vec<Genre>, MetadataError> {
        let relay = self.relay();
        self.cache
            .fetch(
                format!("genres:{}", kind.as_str()),
                TimeDelta::hours(24),
                relay.genres(kind),
            )
            .await
    }

    /// `watch_providers/2` (24 hours).
    pub async fn watch_providers(
        &self,
        kind: MediaKind,
        region: &str,
    ) -> Result<Vec<WatchProvider>, MetadataError> {
        let relay = self.relay();
        self.cache
            .fetch(
                format!("watch_providers:{}:{region}", kind.as_str()),
                TimeDelta::hours(24),
                relay.watch_providers(kind, region),
            )
            .await
    }

    /// `Relay.fetch_raw_seasons/2` (24 hours): every season record of every
    /// ordering of a TVDB series.
    pub async fn tvdb_raw_seasons(
        &self,
        tvdb_id: i64,
    ) -> Result<Vec<serde_json::Value>, MetadataError> {
        let relay = self.relay();
        self.cache
            .fetch(
                format!("tvdb_raw_seasons:{tvdb_id}"),
                TimeDelta::hours(24),
                relay.raw_seasons(tvdb_id),
            )
            .await
    }

    /// `Relay.available_orderings/1` on [`Metadata::tvdb_raw_seasons`].
    pub fn available_orderings(raw_seasons: &[serde_json::Value]) -> BTreeMap<String, usize> {
        crate::tvdb::available_orderings(raw_seasons)
    }

    /// `Relay.fetch_ordering_episodes/4`: every episode of one ordering, per
    /// season cached 24 hours. All seasons must load.
    pub async fn tvdb_ordering_episodes(
        &self,
        tvdb_id: i64,
        order: SeasonOrder,
        raw_seasons: &[serde_json::Value],
    ) -> Result<Vec<OrderingEpisode>, MetadataError> {
        let relay = self.relay();
        let mut stubs: Vec<&serde_json::Value> = raw_seasons
            .iter()
            .filter(|s| {
                s.get("type")
                    .and_then(|t| t.get("type"))
                    .and_then(serde_json::Value::as_str)
                    == Some(order.tvdb_type())
            })
            .collect();
        stubs.sort_by_key(|s| s.get("number").and_then(serde_json::Value::as_i64));
        let mut out = Vec::new();
        for stub in stubs {
            let Some(season_id) = stub.get("id").and_then(serde_json::Value::as_i64) else {
                return Err(MetadataError::Api("season_fetch_failed".into()));
            };
            let number = stub.get("number").and_then(serde_json::Value::as_i64);
            let episodes = self
                .cache
                .fetch(
                    format!("tvdb_ordering_episodes:{tvdb_id}:{season_id}"),
                    TimeDelta::hours(24),
                    relay.season_episode_ids(season_id, number),
                )
                .await?;
            out.extend(episodes);
        }
        Ok(out)
    }
}

/// `Mydia.Metadata.People`: TMDB people through the relay, cached 24 hours.
impl Metadata {
    fn resolved_language(&self, explicit: Option<&str>) -> String {
        explicit.map_or_else(|| self.language(), str::to_owned)
    }

    /// `People.fetch_person_cached/3`: a person with combined credits.
    pub async fn fetch_person(
        &self,
        tmdb_id: i64,
        language: Option<&str>,
    ) -> Result<crate::types::Person, MetadataError> {
        let relay = self.relay();
        let lang = self.resolved_language(language);
        let key = format!("person:metadata_relay:{tmdb_id}:{lang}");
        self.cache
            .fetch(
                key,
                TimeDelta::hours(24),
                relay.person(tmdb_id, Some(&lang)),
            )
            .await
    }

    /// `People.search_people_cached/3`.
    pub async fn search_people(
        &self,
        query: &str,
        language: Option<&str>,
        page: u32,
    ) -> Result<crate::types::PersonPage, MetadataError> {
        let relay = self.relay();
        let lang = self.resolved_language(language);
        let key = format!("person_search:metadata_relay:{query}:{lang}:{page}");
        self.cache
            .fetch(
                key,
                TimeDelta::hours(24),
                relay.search_people(query, Some(&lang), page),
            )
            .await
    }

    /// `People.popular_people_cached/2`.
    pub async fn popular_people(
        &self,
        language: Option<&str>,
        page: u32,
    ) -> Result<crate::types::PersonPage, MetadataError> {
        let relay = self.relay();
        let lang = self.resolved_language(language);
        let key = format!("person_popular:metadata_relay:{lang}:{page}");
        self.cache
            .fetch(
                key,
                TimeDelta::hours(24),
                relay.popular_people(Some(&lang), page),
            )
            .await
    }
}

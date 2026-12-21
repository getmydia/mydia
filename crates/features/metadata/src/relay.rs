//! `Mydia.Metadata.Provider.Relay`: the metadata-relay client. The relay
//! proxies TMDB (`/tmdb/...`) and TVDB (`/tvdb/...`); TVDB answers are
//! transformed into TMDB's shape ([`crate::tvdb`]) so one parser reads both.
//!
//! Requests go through `mydia-net` (the `other` egress category; Elixir has
//! a separate `metadata` category with the same default) with a 30 s
//! timeout. Elixir's Req client also retries transient failures three
//! times; this client does not retry.

// SIMPLIFIED(integration:metadata:relay): no retries; Elixir's Req client retries transient failures three times. Port the retry policy.
use std::collections::HashMap;
use std::time::Duration;

use chrono::TimeDelta;
use mydia_net::{Client, NetError};
use serde_json::Value;
use tokio::task::JoinSet;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::cache::{Cache, IdRegistry};
use crate::error::MetadataError;
use crate::language;
use crate::options::{
    DiscoverOptions, FetchOptions, ImageOptions, SearchOptions, SeasonOptions, SeasonOrder,
};
use crate::tvdb;
use crate::types::{
    Collection, CuratedList, Genre, ImagesResponse, MediaKind, MediaMetadata, Provider,
    RecommendationPools, Ref, ResultsPage, SearchResult, SeasonData, Video, WatchProvider, int,
    list, str_at, string,
};

const TIMEOUT: Duration = Duration::from_secs(30);
const EPISODE_TRANSLATION_TIMEOUT: Duration = Duration::from_secs(15);
const EPISODE_TRANSLATION_CONCURRENCY: usize = 5;

/// What a request produced besides a 2xx JSON body.
enum Fail {
    Status(u16),
    Err(MetadataError),
}

impl From<MetadataError> for Fail {
    fn from(e: MetadataError) -> Self {
        Self::Err(e)
    }
}

impl Fail {
    /// 404 becomes `not_found`, another status `api_error`, as Elixir.
    fn into_error(self, not_found: impl FnOnce() -> String, what: &str) -> MetadataError {
        match self {
            Self::Status(404) => MetadataError::NotFound(not_found()),
            Self::Status(status) => {
                MetadataError::Api(format!("{what} failed with status {status}"))
            }
            Self::Err(e) => e,
        }
    }

    /// Any status is `api_error` (endpoints where Elixir has no 404 case).
    fn into_api(self, what: &str) -> MetadataError {
        match self {
            Self::Status(status) => {
                MetadataError::Api(format!("{what} failed with status {status}"))
            }
            Self::Err(e) => e,
        }
    }
}

/// One relay at one base URL, with the slice's cache and id registry.
#[derive(Clone)]
pub(crate) struct Relay {
    pub(crate) net: Client,
    pub(crate) base: String,
    /// The configured language (`config_language/1`).
    pub(crate) language: String,
    pub(crate) cache: Cache,
    pub(crate) registry: IdRegistry,
}

impl Relay {
    fn url(&self, path: &str, params: &[(&str, String)]) -> Result<String, MetadataError> {
        let mut url = url::Url::parse(&format!("{}{path}", self.base))
            .map_err(|e| MetadataError::InvalidConfig(format!("invalid relay URL: {e}")))?;
        if !params.is_empty() {
            let mut query = url.query_pairs_mut();
            for (k, v) in params {
                query.append_pair(k, v);
            }
        }
        Ok(url.into())
    }

    async fn get(&self, path: &str, params: &[(&str, String)]) -> Result<Value, Fail> {
        let url = self.url(path, params)?;
        self.net.get_json(&url, TIMEOUT).await.map_err(|e| match e {
            NetError::Status(status) => Fail::Status(status),
            NetError::Decode(msg) => Fail::Err(MetadataError::Parse(msg)),
            NetError::Url(msg) => Fail::Err(MetadataError::InvalidConfig(msg)),
            NetError::ProxyUnavailable => Fail::Err(MetadataError::Network(
                "the outbound proxy is unavailable".into(),
            )),
            NetError::TooLarge(_) => Fail::Err(MetadataError::Network(e.to_string())),
            NetError::Request(msg) | NetError::Io(msg) => Fail::Err(MetadataError::Network(msg)),
        })
    }

    fn language_of(&self, explicit: Option<&str>) -> String {
        explicit.map_or_else(|| self.language.clone(), str::to_owned)
    }

    /// `test_connection/1`: `GET /configuration` answers a JSON object.
    pub(crate) async fn test_connection(&self) -> Result<(), MetadataError> {
        match self.get("/configuration", &[]).await {
            Ok(body) if body.is_object() => Ok(()),
            Ok(_) => Err(MetadataError::Network("Relay returned status 200".into())),
            Err(Fail::Status(status)) => Err(MetadataError::Network(format!(
                "Relay returned status {status}"
            ))),
            Err(Fail::Err(e)) => Err(e),
        }
    }

    /// `search/3`: TV shows go to TVDB unless the provider is TMDB; movies
    /// always go to TMDB.
    pub(crate) async fn search(
        &self,
        query: &str,
        opts: &SearchOptions,
    ) -> Result<Vec<SearchResult>, MetadataError> {
        if query.is_empty() {
            return Err(MetadataError::InvalidRequest(
                "Query must be a non-empty string".into(),
            ));
        }
        if opts.media_type == Some(MediaKind::TvShow) && opts.provider != Some(Provider::Tmdb) {
            self.search_tvdb(query, opts).await
        } else {
            self.search_tmdb(query, opts).await
        }
    }

    async fn search_tmdb(
        &self,
        query: &str,
        opts: &SearchOptions,
    ) -> Result<Vec<SearchResult>, MetadataError> {
        let endpoint = match opts.media_type {
            Some(MediaKind::TvShow) => "/tmdb/tv/search",
            _ => "/tmdb/movies/search",
        };
        let mut params = vec![
            ("query", query.to_owned()),
            ("language", self.language_of(opts.language.as_deref())),
            ("include_adult", opts.include_adult.to_string()),
            ("page", opts.page.unwrap_or(1).to_string()),
        ];
        if let (Some(year), Some(kind)) = (opts.year, opts.media_type) {
            let key = match kind {
                MediaKind::Movie => "year",
                MediaKind::TvShow => "first_air_date_year",
            };
            params.push((key, year.to_string()));
        }
        let body = self
            .get(endpoint, &params)
            .await
            .map_err(|f| f.into_api("Search"))?;
        Ok(self.parse_results(&body, opts.media_type))
    }

    async fn search_tvdb(
        &self,
        query: &str,
        opts: &SearchOptions,
    ) -> Result<Vec<SearchResult>, MetadataError> {
        let mut params = vec![("query", query.to_owned()), ("type", "series".to_owned())];
        if let Some(year) = opts.year {
            params.push(("year", year.to_string()));
        }
        let body = self
            .get("/tvdb/search", &params)
            .await
            .map_err(|f| f.into_api("TVDB search"))?;
        let results: Vec<SearchResult> = list(body.get("data"))
            .into_iter()
            .filter(|d| d.is_object())
            .map(tvdb::search_result)
            .collect();
        for r in &results {
            if let Ok(id) = r.provider_id.parse() {
                self.registry.record(Provider::Tvdb, id, MediaKind::TvShow);
            }
        }
        Ok(results)
    }

    /// `parse_search_results/2`: hits without an id are dropped; each id's
    /// type is recorded when the endpoint implies one.
    fn parse_results(&self, body: &Value, kind: Option<MediaKind>) -> Vec<SearchResult> {
        list(body.get("results"))
            .into_iter()
            .filter(|r| r.is_object())
            .map(|r| SearchResult::from_api(r, kind))
            .filter(|r| !r.provider_id.is_empty())
            .inspect(|r| {
                if let (Some(kind), Ok(id)) = (kind, r.provider_id.parse::<i64>()) {
                    self.registry.record(Provider::Tmdb, id, kind);
                }
            })
            .collect()
    }

    /// `fetch_by_ref/3`.
    pub(crate) async fn fetch_by_ref(
        &self,
        r: Ref,
        opts: &FetchOptions,
    ) -> Result<MediaMetadata, MetadataError> {
        match r.provider {
            Provider::Tvdb => self.fetch_tvdb(r.id, opts).await,
            Provider::Tmdb => {
                let kind = if let Some(kind) = opts.media_type {
                    kind
                } else {
                    // A guessed type is vetted against the registry.
                    if let Some(actual) =
                        self.registry
                            .mismatch(Provider::Tmdb, r.id, MediaKind::Movie)
                    {
                        return Err(MetadataError::InvalidRequest(format!(
                            "Provider ID {} is a {}, not a movie",
                            r.id,
                            actual.as_str()
                        )));
                    }
                    MediaKind::Movie
                };
                let append = opts.append_to_response.clone().unwrap_or_else(|| {
                    ["credits", "alternative_titles", "videos", "external_ids"]
                        .map(str::to_owned)
                        .to_vec()
                });
                self.fetch_tmdb(r.id, kind, opts.language.as_deref(), append)
                    .await
            }
        }
    }

    async fn fetch_tmdb(
        &self,
        id: i64,
        kind: MediaKind,
        language: Option<&str>,
        mut append: Vec<String>,
    ) -> Result<MediaMetadata, MetadataError> {
        // Every detail fetch carries the certification; TMDB validates the
        // resource names per endpoint.
        let rating = match kind {
            MediaKind::TvShow => "content_ratings",
            MediaKind::Movie => "release_dates",
        };
        append.push(rating.to_owned());
        let mut unique: Vec<String> = Vec::new();
        for a in append {
            if !unique.contains(&a) {
                unique.push(a);
            }
        }
        let params = [
            ("language", self.language_of(language)),
            ("append_to_response", unique.join(",")),
        ];
        let body = self
            .get(&details_endpoint(kind, &id.to_string()), &params)
            .await
            .map_err(|f| f.into_error(|| format!("Media not found: {id}"), "Fetch"))?;
        self.registry.record(Provider::Tmdb, id, kind);
        Ok(MediaMetadata::from_api(&body, kind, &id.to_string()))
    }

    async fn fetch_tvdb(
        &self,
        id: i64,
        opts: &FetchOptions,
    ) -> Result<MediaMetadata, MetadataError> {
        let kind = opts.media_type.unwrap_or(MediaKind::TvShow);
        if let Some(actual) = self.registry.mismatch(Provider::Tvdb, id, kind) {
            return Err(MetadataError::InvalidRequest(format!(
                "Provider ID {id} is a {}, not a {}",
                actual.as_str(),
                kind.as_str()
            )));
        }
        let language = self.language_of(opts.language.as_deref());
        let body = self
            .get(
                &format!("/tvdb/series/{id}/extended"),
                &[("meta", "translations".to_owned())],
            )
            .await
            .map_err(|f| f.into_error(|| format!("TVDB series not found: {id}"), "TVDB fetch"))?;
        self.registry.record(Provider::Tvdb, id, kind);
        let data = body.get("data").filter(|d| !d.is_null()).unwrap_or(&body);
        let order = opts.season_order.unwrap_or(SeasonOrder::Official);
        let transformed = tvdb::transform_series(data, &language, order);
        let mut meta = MediaMetadata::from_api(&transformed, kind, &id.to_string());
        meta.provider = Provider::Tvdb;
        let tmdb_id = tvdb::remote_id(data, "TheMovieDB.com");
        self.link_cast(tmdb_id.as_deref(), &mut meta).await;
        let preferred = language::tvdb_preferred(&language, str_at(data, "originalLanguage"));
        meta.videos = self
            .tvdb_videos(data, &preferred, &language, tmdb_id.as_deref())
            .await;
        if meta.content_rating.is_none() {
            meta.content_rating = self.tmdb_rating_for_tvdb(tmdb_id.as_deref()).await;
        }
        Ok(meta)
    }

    /// `TvdbCastLink.link_metadata/3`: TMDB person ids for TVDB cast through
    /// the show's TMDB cross-reference. A failed lookup leaves the cast
    /// unlinked and stamps schema version 1, so a backfill refreshes it.
    async fn link_cast(&self, tmdb_id: Option<&str>, meta: &mut MediaMetadata) {
        let Some(tmdb_id) = tmdb_id else { return };
        if meta.cast.is_empty() {
            return;
        }
        let people = self
            .cache
            .fetch(
                format!("tvdb_tmdb_people:{tmdb_id}"),
                TimeDelta::hours(24),
                self.tmdb_people(tmdb_id),
            )
            .await;
        match people {
            Ok(ids) => {
                for member in &mut meta.cast {
                    if let Some(id) = member
                        .name
                        .as_deref()
                        .and_then(|n| ids.get(&normalize_name(n)))
                    {
                        member.tmdb_person_id = Some(*id);
                    }
                }
            }
            Err(()) => meta.schema_version = meta.schema_version.min(1),
        }
    }

    async fn tmdb_people(&self, tmdb_id: &str) -> Result<HashMap<String, i64>, ()> {
        match self
            .get(
                &format!("/tmdb/tv/shows/{tmdb_id}"),
                &[("append_to_response", "aggregate_credits".to_owned())],
            )
            .await
        {
            Ok(body) => {
                let Some(cast) = body
                    .get("aggregate_credits")
                    .and_then(|c| c.get("cast"))
                    .and_then(Value::as_array)
                else {
                    return Ok(HashMap::new());
                };
                let mut by_name: HashMap<String, Vec<i64>> = HashMap::new();
                for person in cast {
                    if let (Some(name), Some(id)) = (str_at(person, "name"), int(person, "id")) {
                        let ids = by_name.entry(normalize_name(name)).or_default();
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }
                }
                Ok(by_name
                    .into_iter()
                    .filter_map(|(name, ids)| match ids.as_slice() {
                        [id] => Some((name, *id)),
                        _ => None,
                    })
                    .collect())
            }
            Err(Fail::Status(404)) => Ok(HashMap::new()),
            Err(_) => Err(()),
        }
    }

    /// TVDB trailers, else TMDB's videos through the cross-reference
    /// (cached a day when found or confirmed empty; a failure is empty and
    /// not cached).
    async fn tvdb_videos(
        &self,
        data: &Value,
        preferred: &[String],
        language: &str,
        tmdb_id: Option<&str>,
    ) -> Vec<Video> {
        let own = Video::from_tvdb_trailers(data.get("trailers"), preferred);
        if !own.is_empty() {
            return own;
        }
        let Some(tmdb_id) = tmdb_id.and_then(|id| id.parse::<i64>().ok()) else {
            return Vec::new();
        };
        self.cache
            .fetch(
                format!("tvdb_tmdb_videos:{tmdb_id}:{language}"),
                TimeDelta::hours(24),
                async {
                    self.fetch_tmdb(tmdb_id, MediaKind::TvShow, None, vec!["videos".into()])
                        .await
                        .map(|m| m.videos)
                },
            )
            .await
            .unwrap_or_default()
    }

    /// The TMDB certification of a TVDB show without one (cached a day).
    async fn tmdb_rating_for_tvdb(&self, tmdb_id: Option<&str>) -> Option<String> {
        let tmdb_id = tmdb_id?.parse::<i64>().ok()?;
        self.cache
            .fetch(
                format!("tvdb_tmdb_rating:{tmdb_id}"),
                TimeDelta::hours(24),
                async {
                    self.fetch_tmdb(tmdb_id, MediaKind::TvShow, None, Vec::new())
                        .await
                        .map(|m| m.content_rating)
                },
            )
            .await
            .ok()
            .flatten()
    }

    /// `fetch_raw_seasons/2`: every ordering's season records, unfiltered.
    pub(crate) async fn raw_seasons(&self, tvdb_id: i64) -> Result<Vec<Value>, MetadataError> {
        let body = self
            .get(
                &format!("/tvdb/series/{tvdb_id}/extended"),
                &[("meta", "translations".to_owned())],
            )
            .await
            .map_err(|f| {
                f.into_error(|| format!("TVDB series not found: {tvdb_id}"), "TVDB fetch")
            })?;
        let data = body.get("data").filter(|d| !d.is_null()).unwrap_or(&body);
        Ok(list(data.get("seasons")).into_iter().cloned().collect())
    }

    /// The episodes of one TVDB season, as fetched from that ordering.
    pub(crate) async fn season_episode_ids(
        &self,
        tvdb_season_id: i64,
        season_number: Option<i64>,
    ) -> Result<Vec<crate::OrderingEpisode>, MetadataError> {
        let body = self
            .get(&format!("/tvdb/seasons/{tvdb_season_id}/extended"), &[])
            .await
            .map_err(|f| {
                f.into_error(
                    || format!("TVDB season not found: {tvdb_season_id}"),
                    "TVDB season fetch",
                )
            })?;
        let data = body.get("data").filter(|d| !d.is_null()).unwrap_or(&body);
        Ok(list(data.get("episodes"))
            .into_iter()
            .filter_map(|ep| {
                let episode_number = int(ep, "number")?;
                Some(crate::OrderingEpisode {
                    provider_episode_id: crate::types::id_opt(ep.get("id")),
                    season_number: int(ep, "seasonNumber").or(season_number),
                    episode_number,
                })
            })
            .collect())
    }

    /// `fetch_images_by_ref/3`.
    pub(crate) async fn images(
        &self,
        r: Ref,
        opts: &ImageOptions,
    ) -> Result<ImagesResponse, MetadataError> {
        match r.provider {
            Provider::Tvdb => {
                let id = r.id;
                let body = self
                    .get(&format!("/tvdb/series/{id}/extended"), &[])
                    .await
                    .map_err(|f| {
                        f.into_error(
                            || format!("TVDB series not found: {id}"),
                            "TVDB fetch images",
                        )
                    })?;
                let data = body.get("data").filter(|d| !d.is_null()).unwrap_or(&body);
                Ok(ImagesResponse::from_tvdb_artworks(data.get("artworks")))
            }
            Provider::Tmdb => {
                let kind = opts.media_type.unwrap_or(MediaKind::Movie);
                let mut params = Vec::new();
                if let Some(l) = &opts.language {
                    params.push(("language", l.clone()));
                }
                if let Some(l) = &opts.include_image_language {
                    params.push(("include_image_language", l.clone()));
                }
                let id = r.id.to_string();
                let body = self
                    .get(&format!("{}/images", details_endpoint(kind, &id)), &params)
                    .await
                    .map_err(|f| {
                        f.into_error(|| format!("Media not found: {id}"), "Fetch images")
                    })?;
                Ok(ImagesResponse::from_api(&body))
            }
        }
    }

    /// `fetch_season_by_ref/4`: a TVDB season by its own id, else the TMDB
    /// series' season.
    pub(crate) async fn season(
        &self,
        r: Ref,
        season_number: i64,
        opts: &SeasonOptions,
    ) -> Result<SeasonData, MetadataError> {
        let language = self.language_of(opts.language.as_deref());
        if let Some(season_id) = opts.tvdb_season_id {
            let preferred = language::tvdb_preferred(&language, opts.original_language.as_deref());
            let body = self
                .get(
                    &format!("/tvdb/seasons/{season_id}/extended"),
                    &[("meta", "translations".to_owned())],
                )
                .await
                .map_err(|f| {
                    f.into_error(
                        || format!("TVDB season not found: {season_id}"),
                        "TVDB fetch season",
                    )
                })?;
            let mut data = body
                .get("data")
                .filter(|d| !d.is_null())
                .unwrap_or(&body)
                .clone();
            self.enrich_episode_translations(&mut data).await;
            return Ok(SeasonData::from_tvdb(&data, &preferred));
        }
        let id = r.id;
        let body = self
            .get(
                &format!("/tmdb/tv/shows/{id}/{season_number}"),
                &[("language", language)],
            )
            .await
            .map_err(|f| {
                f.into_error(
                    || format!("Season not found: {id}/{season_number}"),
                    "Fetch season",
                )
            })?;
        Ok(SeasonData::from_api(&body))
    }

    /// Each episode's translation bundle, fetched five at a time; an episode
    /// whose fetch fails or times out keeps its untranslated record.
    async fn enrich_episode_translations(&self, data: &mut Value) {
        let Some(episodes) = data.get_mut("episodes").and_then(Value::as_array_mut) else {
            return;
        };
        let ids: Vec<(usize, String)> = episodes
            .iter()
            .enumerate()
            .filter_map(|(i, ep)| crate::types::id_opt(ep.get("id")).map(|id| (i, id)))
            .collect();
        let mut found: HashMap<usize, Value> = HashMap::new();
        for chunk in ids.chunks(EPISODE_TRANSLATION_CONCURRENCY) {
            let mut set = JoinSet::new();
            for (index, id) in chunk.iter().cloned() {
                let relay = self.clone();
                set.spawn(async move {
                    let fetched = tokio::time::timeout(
                        EPISODE_TRANSLATION_TIMEOUT,
                        relay.get(
                            &format!("/tvdb/episodes/{id}/extended"),
                            &[("meta", "translations".to_owned())],
                        ),
                    )
                    .await;
                    if let Ok(Ok(body)) = fetched {
                        let ep = body.get("data").filter(|d| !d.is_null()).unwrap_or(&body);
                        Some((
                            index,
                            ep.get("translations").cloned().unwrap_or(Value::Null),
                        ))
                    } else {
                        tracing::warn!(
                            episode_id = %id,
                            "TVDB episode translation fetch failed; keeping untranslated episode"
                        );
                        None
                    }
                });
            }
            while let Some(done) = set.join_next().await {
                if let Ok(Some((index, translations))) = done {
                    found.insert(index, translations);
                }
            }
        }
        for (index, translations) in found {
            if let Some(Value::Object(ep)) = episodes.get_mut(index) {
                ep.insert("translations".to_owned(), translations);
            }
        }
    }

    /// `fetch_trending/2`.
    pub(crate) async fn trending(
        &self,
        kind: MediaKind,
        page: u32,
    ) -> Result<Vec<SearchResult>, MetadataError> {
        let params = [
            ("language", self.language.clone()),
            ("page", page.to_string()),
        ];
        let body = self
            .get(CuratedList::Trending.endpoint(kind), &params)
            .await
            .map_err(|f| f.into_api("Fetch trending"))?;
        Ok(self.parse_results(&body, Some(kind)))
    }

    /// `fetch_curated/3`.
    pub(crate) async fn curated(
        &self,
        list_type: CuratedList,
        kind: MediaKind,
        page: u32,
    ) -> Result<ResultsPage, MetadataError> {
        let params = [
            ("language", self.language.clone()),
            ("page", page.to_string()),
        ];
        let body = self
            .get(list_type.endpoint(kind), &params)
            .await
            .map_err(|f| f.into_api("Fetch curated list"))?;
        Ok(self.page_of(&body, kind, page))
    }

    fn page_of(&self, body: &Value, kind: MediaKind, page: u32) -> ResultsPage {
        ResultsPage {
            results: self.parse_results(body, Some(kind)),
            page,
            total_pages: body
                .get("total_pages")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(1),
        }
    }

    /// `fetch_discover/3`.
    pub(crate) async fn discover(
        &self,
        kind: MediaKind,
        opts: &DiscoverOptions,
    ) -> Result<ResultsPage, MetadataError> {
        let page = opts.page.unwrap_or(1);
        let endpoint = match kind {
            MediaKind::TvShow => "/tmdb/tv/discover",
            MediaKind::Movie => "/tmdb/movies/discover",
        };
        let (year_key, gte_key, lte_key) = match (kind, &opts.region) {
            (MediaKind::TvShow, _) => (
                "first_air_date_year",
                "first_air_date.gte",
                "first_air_date.lte",
            ),
            (MediaKind::Movie, None) => (
                "primary_release_year",
                "primary_release_date.gte",
                "primary_release_date.lte",
            ),
            (MediaKind::Movie, Some(_)) => (
                "primary_release_year",
                "release_date.gte",
                "release_date.lte",
            ),
        };
        let mut params = vec![
            ("language", self.language.clone()),
            ("page", page.to_string()),
            (
                "sort_by",
                opts.sort_by
                    .clone()
                    .unwrap_or_else(|| "popularity.desc".to_owned()),
            ),
        ];
        let optional: [(&str, Option<String>); 15] = [
            ("with_genres", opts.genres.clone()),
            ("without_genres", opts.without_genres.clone()),
            ("with_original_language", opts.original_language.clone()),
            (year_key, opts.year.map(|y| y.to_string())),
            ("vote_average.gte", opts.min_rating.clone()),
            ("vote_count.gte", opts.min_votes.clone()),
            ("certification_country", opts.certification_country.clone()),
            ("certification.lte", opts.certification_lte.clone()),
            ("region", opts.region.clone()),
            ("with_release_type", opts.with_release_type.clone()),
            ("watch_region", opts.watch_region.clone()),
            ("with_watch_providers", opts.with_watch_providers.clone()),
            (
                "with_watch_monetization_types",
                opts.with_watch_monetization_types.clone(),
            ),
            (gte_key, opts.release_date_gte.clone()),
            (lte_key, opts.release_date_lte.clone()),
        ];
        params.extend(optional.into_iter().filter_map(|(k, v)| v.map(|v| (k, v))));
        let body = self
            .get(endpoint, &params)
            .await
            .map_err(|f| f.into_api("Discover"))?;
        Ok(self.page_of(&body, kind, page))
    }

    /// `fetch_collection/3`.
    pub(crate) async fn collection(
        &self,
        collection_id: i64,
        language: Option<&str>,
    ) -> Result<Collection, MetadataError> {
        let body = self
            .get(
                &format!("/tmdb/collections/{collection_id}"),
                &[("language", self.language_of(language))],
            )
            .await
            .map_err(|f| {
                f.into_error(
                    || format!("Collection not found: {collection_id}"),
                    "Fetch collection",
                )
            })?;
        if !body.is_object() {
            return Err(MetadataError::Api(
                "Collection response was not an object".into(),
            ));
        }
        Ok(Collection::from_api(&body))
    }

    /// `fetch_recommendations/3`.
    pub(crate) async fn recommendations(
        &self,
        tmdb_id: i64,
        kind: MediaKind,
        language: Option<&str>,
    ) -> Result<RecommendationPools, MetadataError> {
        let id = tmdb_id.to_string();
        let params = [
            ("language", self.language_of(language)),
            ("append_to_response", "recommendations,similar".to_owned()),
        ];
        let body = self
            .get(&details_endpoint(kind, &id), &params)
            .await
            .map_err(|f| {
                f.into_error(|| format!("Media not found: {id}"), "Fetch recommendations")
            })?;
        let empty = Value::Null;
        Ok(RecommendationPools {
            recommendations: self
                .parse_results(body.get("recommendations").unwrap_or(&empty), Some(kind)),
            similar: self.parse_results(body.get("similar").unwrap_or(&empty), Some(kind)),
        })
    }

    /// `fetch_genres/2`.
    pub(crate) async fn genres(&self, kind: MediaKind) -> Result<Vec<Genre>, MetadataError> {
        let endpoint = match kind {
            MediaKind::TvShow => "/tmdb/genre/tv",
            MediaKind::Movie => "/tmdb/genre/movie",
        };
        let body = self
            .get(endpoint, &[])
            .await
            .map_err(|f| f.into_api("Fetch genres"))?;
        Ok(list(body.get("genres"))
            .into_iter()
            .map(|g| Genre {
                id: int(g, "id"),
                name: string(g, "name"),
            })
            .collect())
    }

    /// `fetch_watch_providers/3`, by the region's display priority.
    pub(crate) async fn watch_providers(
        &self,
        kind: MediaKind,
        region: &str,
    ) -> Result<Vec<WatchProvider>, MetadataError> {
        let endpoint = match kind {
            MediaKind::TvShow => "/tmdb/watch/providers/tv",
            MediaKind::Movie => "/tmdb/watch/providers/movie",
        };
        let body = self
            .get(endpoint, &[("watch_region", region.to_owned())])
            .await
            .map_err(|f| f.into_api("Fetch watch providers"))?;
        let mut providers: Vec<WatchProvider> = list(body.get("results"))
            .into_iter()
            .filter_map(|r| WatchProvider::from_api(r, region))
            .collect();
        providers.sort_by_key(|p| p.display_priority);
        Ok(providers)
    }
}

fn details_endpoint(kind: MediaKind, id: &str) -> String {
    match kind {
        MediaKind::Movie => format!("/tmdb/movies/{id}"),
        MediaKind::TvShow => format!("/tmdb/tv/shows/{id}"),
    }
}

/// `TvdbCastLink.normalize_name/1`: decomposed, marks stripped, lowercased,
/// trimmed.
fn normalize_name(name: &str) -> String {
    name.nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
        .trim()
        .to_owned()
}

impl Relay {
    /// `People.fetch_person/3`: a TMDB person with combined credits.
    pub(crate) async fn person(
        &self,
        tmdb_id: i64,
        language: Option<&str>,
    ) -> Result<crate::types::Person, MetadataError> {
        let params = vec![
            ("language", self.language_of(language)),
            ("append_to_response", "combined_credits".to_owned()),
        ];
        let body = match self.get(&format!("/tmdb/person/{tmdb_id}"), &params).await {
            Ok(body) => body,
            Err(Fail::Status(404)) => {
                return Err(MetadataError::NotFound(format!(
                    "Person not found: {tmdb_id}"
                )));
            }
            Err(fail) => return Err(fail.into_api("Fetch person")),
        };
        if body.get("id").is_some() {
            crate::types::Person::from_api_response(&body)
                .ok_or_else(|| MetadataError::Api("Person response was not a person object".into()))
        } else {
            Err(MetadataError::Api(
                "Person response was not a person object".into(),
            ))
        }
    }

    fn person_page(body: &Value, requested: u32) -> crate::types::PersonPage {
        let page = crate::types::positive_page(body.get("page"), requested);
        crate::types::PersonPage {
            results: crate::types::person_search_results(body.get("results")),
            page,
            total_pages: crate::types::positive_page(body.get("total_pages"), page),
        }
    }

    async fn fetch_person_page(
        &self,
        path: &str,
        params: &[(&str, String)],
        requested: u32,
        label: &str,
    ) -> Result<crate::types::PersonPage, MetadataError> {
        let body = self
            .get(path, params)
            .await
            .map_err(|fail| fail.into_api(label))?;
        if body.is_object() {
            Ok(Self::person_page(&body, requested))
        } else {
            Ok(crate::types::PersonPage {
                results: Vec::new(),
                page: requested,
                total_pages: requested,
            })
        }
    }

    /// `People.search_people/3`: adult entries always excluded.
    pub(crate) async fn search_people(
        &self,
        query: &str,
        language: Option<&str>,
        page: u32,
    ) -> Result<crate::types::PersonPage, MetadataError> {
        let params = vec![
            ("query", query.to_owned()),
            ("language", self.language_of(language)),
            ("include_adult", "false".to_owned()),
            ("page", page.to_string()),
        ];
        self.fetch_person_page("/tmdb/person/search", &params, page, "Person search")
            .await
    }

    /// `People.popular_people/2`.
    pub(crate) async fn popular_people(
        &self,
        language: Option<&str>,
        page: u32,
    ) -> Result<crate::types::PersonPage, MetadataError> {
        let params = vec![
            ("language", self.language_of(language)),
            ("page", page.to_string()),
        ];
        self.fetch_person_page("/tmdb/person/popular", &params, page, "Popular people")
            .await
    }
}

//! `Mydia.Media.RemoteFilter` and `Mydia.Media.RemoteSignals`: content
//! restrictions over metadata catalog search hits, which carry no stored
//! category or certification.
//!
//! A hit's category is classified from its genres, origin countries and
//! original language (TMDB sends them; TVDB search hits do not). A
//! certification is not in a search hit, so a restricted scope fetches the
//! detail with only the rating resource appended, cached a day (failed
//! lookups a minute) as `RemoteSignals` does. An age limit refuses a title
//! whose certification cannot be read.

use std::collections::HashMap;

use chrono::TimeDelta;
use mydia_core::auth::Restrictions;

use crate::content_rating::min_age;
use crate::options::FetchOptions;
use crate::service::Metadata;
use crate::types::{MediaKind, Ref, SearchResult};

/// `RemoteSignals` for a title that is not in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSignals {
    pub content_rating: Option<String>,
    pub age: Option<i32>,
    /// `movie`, `anime_movie`, `cartoon_movie`, `tv_show`, `anime_series` or
    /// `cartoon_series`.
    pub category: Option<String>,
}

/// `CategoryClassifier.classify_from_metadata/2` from already-resolved genre
/// names, origin countries and original language.
pub fn classify(
    media_type: MediaKind,
    genres: &[String],
    origin_country: &[String],
    original_language: Option<&str>,
) -> &'static str {
    let animated = genres.iter().any(|g| g == "Animation" || g == "Anime");
    let japanese_origin = origin_country
        .iter()
        .any(|c| c.eq_ignore_ascii_case("JP") || c.eq_ignore_ascii_case("JPN"))
        || original_language
            .is_some_and(|l| l.eq_ignore_ascii_case("ja") || l.eq_ignore_ascii_case("jpn"))
        || genres.iter().any(|g| g == "Anime");
    match media_type {
        MediaKind::Movie => {
            if animated && japanese_origin {
                "anime_movie"
            } else if animated {
                "cartoon_movie"
            } else {
                "movie"
            }
        }
        MediaKind::TvShow => {
            if animated && japanese_origin {
                "anime_series"
            } else if animated {
                "cartoon_series"
            } else {
                "tv_show"
            }
        }
    }
}

fn no_signals(result: &SearchResult) -> bool {
    result.genre_ids.is_empty()
        && result.origin_country.is_empty()
        && result.original_language.is_none()
}

fn category_ok(category: Option<&str>, restrictions: &Restrictions) -> bool {
    match restrictions.allowed_categories.as_deref() {
        None | Some([]) => true,
        Some(allowed) => category.is_some_and(|c| allowed.iter().any(|a| a == c)),
    }
}

fn age_ok(age: Option<i32>, restrictions: &Restrictions) -> bool {
    match restrictions.max_content_age {
        None => true,
        Some(max) => age.is_some_and(|a| a <= max),
    }
}

/// `Restrictions.allowed?/3` for a title that is not in the library, given
/// its category and minimum age: a missing category or age fails an active
/// limit.
pub fn allowed(category: Option<&str>, age: Option<i32>, restrictions: &Restrictions) -> bool {
    category_ok(category, restrictions) && age_ok(age, restrictions)
}

impl Metadata {
    /// Keeps only the catalog results this scope may see
    /// (`RemoteFilter.filter/3`), adding `content_rating` when a lookup found
    /// it.
    pub async fn filter_results(
        &self,
        results: Vec<SearchResult>,
        restrictions: &Restrictions,
    ) -> Vec<SearchResult> {
        if restrictions.is_unrestricted() || results.is_empty() {
            return results;
        }
        let has_category_limit = restrictions
            .allowed_categories
            .as_deref()
            .is_some_and(|c| !c.is_empty());
        let has_age_limit = restrictions.max_content_age.is_some();

        let mut signals: HashMap<(MediaKind, Ref), Option<RemoteSignals>> = HashMap::new();
        let mut needed: Vec<(MediaKind, Ref)> = Vec::new();
        for result in &results {
            let needs_lookup = has_age_limit || (has_category_limit && no_signals(result));
            if !needs_lookup {
                continue;
            }
            if let Some(r) = Ref::from_search_result(result) {
                let key = (result.media_type, r);
                if !needed.contains(&key) {
                    needed.push(key);
                }
            }
        }
        for (media_type, r) in needed {
            let found = self.remote_signals(r, media_type).await;
            signals.insert((media_type, r), found);
        }

        let mut genre_names: HashMap<MediaKind, HashMap<i64, String>> = HashMap::new();
        let mut out = Vec::with_capacity(results.len());
        for result in results {
            // `found_signals/2`: a result without a positive integer id or
            // whose lookup failed counts as `:error` only when it carries no
            // signals of its own to classify from.
            let (found, lookup_failed) = match Ref::from_search_result(&result) {
                Some(r) => match signals.get(&(result.media_type, r)) {
                    Some(Some(s)) => (Some(s.clone()), false),
                    Some(None) => (None, true),
                    None => (None, false),
                },
                None => (None, no_signals(&result)),
            };
            let category = if lookup_failed && no_signals(&result) {
                None
            } else if let Some(ref found) = found {
                match &found.category {
                    Some(c) => Some(c.clone()),
                    None => Some(classify_result(self, &mut genre_names, &result).await),
                }
            } else {
                Some(classify_result(self, &mut genre_names, &result).await)
            };
            let age = found.as_ref().and_then(|s| s.age);
            if !allowed(category.as_deref(), age, restrictions) {
                continue;
            }
            let mut result = result;
            if let Some(found) = found
                && found.content_rating.is_some()
            {
                result.content_rating = found.content_rating;
            }
            out.push(result);
        }
        out
    }

    /// `RemoteSignals.fetch_many` for one ref: the detail with only the
    /// certification appended, cached a day for a success and a minute for a
    /// failure.
    async fn remote_signals(&self, r: Ref, media_type: MediaKind) -> Option<RemoteSignals> {
        let key = format!("remote_signals:{r}:{}", media_type.as_str());
        if let Some(cached) = self.cache.get::<Option<RemoteSignals>>(&key) {
            return cached;
        }
        let fetched = self
            .fetch_by_ref(
                r,
                &FetchOptions {
                    media_type: Some(media_type),
                    append_to_response: Some(Vec::new()),
                    ..FetchOptions::default()
                },
            )
            .await;
        if let Ok(meta) = fetched {
            let category = classify(
                media_type,
                &meta.genres,
                &meta.origin_country,
                meta.original_language.as_deref(),
            )
            .to_owned();
            let signals = RemoteSignals {
                age: min_age(meta.content_rating.as_deref()),
                content_rating: meta.content_rating,
                category: Some(category),
            };
            self.cache
                .put(key, Some(signals.clone()), TimeDelta::hours(24));
            Some(signals)
        } else {
            self.cache
                .put(key, None::<RemoteSignals>, TimeDelta::seconds(60));
            None
        }
    }
}

async fn classify_result(
    metadata: &Metadata,
    cache: &mut HashMap<MediaKind, HashMap<i64, String>>,
    result: &SearchResult,
) -> String {
    let names = if let Some(names) = cache.get(&result.media_type) {
        names.clone()
    } else {
        let names = match metadata.genres(result.media_type).await {
            Ok(list) => list
                .into_iter()
                .filter_map(|genre| Some((genre.id?, genre.name?)))
                .collect(),
            Err(_) => HashMap::new(),
        };
        cache.insert(result.media_type, names.clone());
        names
    };
    let genre_names = result
        .genre_ids
        .iter()
        .filter_map(|id| names.get(id).cloned())
        .collect::<Vec<_>>();
    classify(
        result.media_type,
        &genre_names,
        &result.origin_country,
        result.original_language.as_deref(),
    )
    .to_owned()
}

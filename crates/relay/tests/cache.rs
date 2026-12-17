//! Ports of `cache_test.exs`, `cache/in_memory_test.exs`, `cache/redis_test.exs`
//! and `cache/settling_test.exs`, plus the Redis compatibility tests.
//!
//! Each Redis test starts its own `redis-server` (`support/own_redis.rs`) and
//! is skipped when none is on `PATH`, unless `MYDIA_REQUIRE_REDIS=1`.

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "ported tests are named <elixir file stem>__<test name>"
)]

use std::time::Duration;

use bytes::Bytes;
use chrono::NaiveDate;
use mydia_relay::cache::redis::{RedisCache, RedisHandle, RedisOpts, parse_url};
use mydia_relay::cache::{Cache, CacheAdapter, CachedResponse, InMemory, etf, settling, ttl};

#[path = "support/own_redis.rs"]
mod own_redis;
use own_redis::OwnRedis;

const MIN: Duration = Duration::from_mins(1);

fn hours(h: u64) -> Duration {
    Duration::from_hours(h)
}

fn resp(body: &str) -> CachedResponse {
    CachedResponse {
        status: 200,
        headers: vec![(b"content-type".to_vec(), b"application/json".to_vec())],
        body: Bytes::from(body.to_owned()),
        ttl_ms: 60_000,
        stored_at_ms: 1_700_000_000_000,
    }
}

async fn sleep(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

fn is_float(v: &serde_json::Value) -> bool {
    v.is_f64()
}

// ── Redis test support ───────────────────────────────────────────────────────

fn unique(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    format!(
        "{prefix}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    )
}

/// A handle to the test server, or to a closed port (nothing listens on 1).
fn closed_handle() -> RedisHandle {
    RedisHandle::new(&RedisOpts {
        host: "127.0.0.1".into(),
        port: 1,
        password: None,
    })
    .unwrap()
}

async fn raw_get(handle: &RedisHandle, key: &str) -> Option<Vec<u8>> {
    handle.get_raw(key).await.unwrap()
}

/// Deletes the keys a Redis test wrote, also when it fails.
/// It connects on its own runtime: the test's connection is driven by the
/// test's runtime, which is blocked while this runs.
struct Cleanup(String, Vec<String>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let (url, keys) = (self.0.clone(), std::mem::take(&mut self.1));
        let _ = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let handle = RedisHandle::from_url(&url).unwrap();
                    for k in keys {
                        let _ = handle.del(&format!("metadata_relay:{k}")).await;
                    }
                });
        })
        .join();
    }
}

// ── cache_test.exs ───────────────────────────────────────────────────────────

fn mem() -> Cache {
    Cache::new(None)
}

#[test]
fn cache_test__build_key_3_builds_key_from_method_path_and_query_string() {
    assert_eq!(
        Cache::build_key("GET", "/tmdb/movies/search", "query=matrix"),
        "GET:/tmdb/movies/search:query=matrix"
    );
}

#[test]
fn cache_test__build_key_3_handles_empty_query_string() {
    assert_eq!(
        Cache::build_key("GET", "/tmdb/movies/603", ""),
        "GET:/tmdb/movies/603:"
    );
}

#[test]
fn cache_test__build_key_3_handles_post_requests() {
    assert_eq!(
        Cache::build_key("POST", "/tmdb/auth", "key=value"),
        "POST:/tmdb/auth:key=value"
    );
}

#[test]
fn cache_test__build_key_3_preserves_full_query_string_structure() {
    assert_eq!(
        Cache::build_key("GET", "/path", "a=1&b=2&c=3"),
        "GET:/path:a=1&b=2&c=3"
    );
}

#[tokio::test]
async fn cache_test__get_1_and_put_3_stores_and_retrieves_values() {
    let cache = mem();
    let key = Cache::build_key("GET", "/test", "");
    cache.put(&key, &resp("test_value"), None).await;
    assert_eq!(cache.get(&key).await, Some(resp("test_value")));
}

#[tokio::test]
async fn cache_test__get_1_and_put_3_returns_not_found_for_missing_keys() {
    assert_eq!(mem().get("nonexistent:key").await, None);
}

#[tokio::test]
async fn cache_test__get_1_and_put_3_stores_complex_values() {
    let cache = mem();
    let key = Cache::build_key("GET", "/api/data", "");
    let value = CachedResponse {
        status: 200,
        headers: vec![(b"content-type".to_vec(), b"json".to_vec())],
        body: Bytes::from_static(br#"{"data":[1,2,3]}"#),
        ttl_ms: 1,
        stored_at_ms: 2,
    };
    cache.put(&key, &value, None).await;
    assert_eq!(cache.get(&key).await, Some(value));
}

#[tokio::test]
async fn cache_test__get_1_and_put_3_allows_explicit_ttl_override() {
    let cache = mem();
    let key = Cache::build_key("GET", "/custom", "");
    cache
        .put(&key, &resp("value"), Some(Duration::from_millis(100)))
        .await;
    assert_eq!(cache.get(&key).await, Some(resp("value")));
    sleep(150).await;
    assert_eq!(cache.get(&key).await, None);
}

async fn stored_and_retrieved(path: &str, query: &str, body: &str) {
    let cache = mem();
    let key = Cache::build_key("GET", path, query);
    cache.put(&key, &resp(body), None).await;
    assert_eq!(cache.get(&key).await, Some(resp(body)));
}

#[tokio::test]
async fn cache_test__automatic_ttl_selection_uses_90_day_ttl_for_image_paths() {
    let cache = mem();
    let key = Cache::build_key("GET", "/tmdb/images/poster.jpg", "");
    cache.put(&key, &resp("image_data"), None).await;
    sleep(100).await;
    assert_eq!(cache.get(&key).await, Some(resp("image_data")));
    assert_eq!(ttl::auto_ttl(&key), hours(24 * 90));
}

#[tokio::test]
async fn cache_test__automatic_ttl_selection_uses_1_hour_ttl_for_trending_paths() {
    stored_and_retrieved("/tmdb/trending/movies", "", "trending_data").await;
    assert_eq!(ttl::auto_ttl("GET:/tmdb/trending/movies:"), hours(1));
}

#[tokio::test]
async fn cache_test__automatic_ttl_selection_uses_7_day_ttl_for_search_results() {
    stored_and_retrieved("/tmdb/movies/search", "query=matrix", "search_results").await;
    assert_eq!(
        ttl::auto_ttl("GET:/tmdb/movies/search:query=matrix"),
        hours(24 * 7)
    );
}

#[tokio::test]
async fn cache_test__automatic_ttl_selection_uses_30_day_ttl_for_movie_details_by_id() {
    stored_and_retrieved("/tmdb/movies/603", "", "movie_data").await;
    assert_eq!(ttl::auto_ttl("GET:/tmdb/movies/603:"), hours(24 * 30));
}

#[tokio::test]
async fn cache_test__automatic_ttl_selection_uses_30_day_ttl_for_tv_show_details_by_id() {
    stored_and_retrieved("/tmdb/tv/shows/1234", "", "tv_data").await;
    assert_eq!(ttl::auto_ttl("GET:/tmdb/tv/shows/1234:"), hours(24 * 30));
}

#[tokio::test]
async fn cache_test__automatic_ttl_selection_uses_14_day_ttl_for_season_episode_data() {
    stored_and_retrieved("/tmdb/tv/shows/1234/1/5", "", "episode_data").await;
    assert_eq!(
        ttl::auto_ttl("GET:/tmdb/tv/shows/1234/1/5:"),
        hours(24 * 14)
    );
}

#[tokio::test]
async fn cache_test__automatic_ttl_selection_does_not_apply_details_ttl_to_search_paths() {
    stored_and_retrieved("/tmdb/movies/search", "query=123", "search_data").await;
    assert_eq!(
        ttl::auto_ttl("GET:/tmdb/movies/search:query=123"),
        hours(24 * 7)
    );
}

#[tokio::test]
async fn cache_test__automatic_ttl_selection_uses_default_ttl_for_unknown_paths() {
    stored_and_retrieved("/api/generic", "", "generic_data").await;
    assert_eq!(ttl::auto_ttl("GET:/api/generic:"), hours(24 * 30));
}

#[tokio::test]
async fn cache_test__clear_0_removes_all_cached_entries() {
    let cache = mem();
    let (k1, k2) = (
        Cache::build_key("GET", "/path1", ""),
        Cache::build_key("GET", "/path2", ""),
    );
    cache.put(&k1, &resp("value1"), None).await;
    cache.put(&k2, &resp("value2"), None).await;
    cache.clear().await;
    assert_eq!(cache.get(&k1).await, None);
    assert_eq!(cache.get(&k2).await, None);
}

#[tokio::test]
async fn cache_test__stats_0_returns_cache_statistics() {
    let cache = mem();
    cache.clear().await;
    let stats = cache.stats().await;
    assert!(stats.is_object());
    assert_eq!(stats["adapter"], "in_memory");
    assert!(stats["hits"].is_u64());
    assert!(stats["misses"].is_u64());
    assert!(stats["hit_rate_pct"].is_number());
}

#[tokio::test]
async fn cache_test__stats_0_stats_reflect_actual_cache_operations() {
    let cache = mem();
    cache.clear().await;
    let key = Cache::build_key("GET", "/test", "");
    cache.get(&key).await;
    cache.put(&key, &resp("value"), None).await;
    cache.get(&key).await;
    let stats = cache.stats().await;
    assert!(stats["misses"].as_u64().unwrap() >= 1);
    assert!(stats["hits"].as_u64().unwrap() >= 1);
    assert!(stats["total_requests"].as_u64().unwrap() >= 2);
}

#[tokio::test]
async fn cache_test__adapter_selection_uses_in_memory_adapter_by_default() {
    let cache = mem();
    let key = Cache::build_key("GET", "/test", "");
    cache.put(&key, &resp("test"), None).await;
    assert_eq!(cache.stats().await["adapter"], "in_memory");
}

#[tokio::test]
async fn cache_test__adapter_selection_uses_redis_adapter_when_configured() {
    // A handle to a server that is not there: configured, failing gracefully.
    let cache = Cache::new(Some(closed_handle()));
    assert_eq!(cache.stats().await["adapter"], "redis");
}

#[test]
fn cache_test__ttl_for_1_for_watch_providers_watch_provider_lists_expire_after_a_day() {
    assert_eq!(
        ttl::auto_ttl("GET:/tmdb/watch/providers/movie:watch_region=CA"),
        hours(24)
    );
}

#[test]
fn cache_test__ttl_for_1_for_people_a_person_s_details_and_credits_expire_after_three_days() {
    assert_eq!(ttl::auto_ttl("GET:/tmdb/person/4242:"), hours(24 * 3));
}

#[test]
fn cache_test__ttl_for_1_for_people_a_person_search_keeps_the_search_ttl() {
    assert_eq!(
        ttl::auto_ttl("GET:/tmdb/person/search:query=wren"),
        hours(24 * 7)
    );
}

#[test]
fn cache_test__ttl_for_1_for_people_the_popular_people_list_is_a_ranked_list_and_expires_after_an_hour()
 {
    assert_eq!(ttl::auto_ttl("GET:/tmdb/person/popular:page=1"), hours(1));
}

#[test]
fn cache_test__ttl_for_1_for_ranked_lists_every_ranked_list_expires_after_an_hour() {
    for path in [
        "/tmdb/movies/discover",
        "/tmdb/tv/discover",
        "/tmdb/movies/popular",
        "/tmdb/tv/popular",
        "/tmdb/movies/upcoming",
        "/tmdb/movies/now_playing",
        "/tmdb/tv/on_the_air",
        "/tmdb/tv/airing_today",
    ] {
        let key = Cache::build_key("GET", path, "page=7&sort_by=popularity.desc");
        assert_eq!(ttl::auto_ttl(&key), hours(1), "{path}");
    }
}

#[test]
fn cache_test__ttl_for_1_for_ranked_lists_a_fixed_tmdb_list_keeps_the_long_metadata_ttl() {
    assert_eq!(ttl::auto_ttl("GET:/tmdb/list/8512:page=1"), hours(24 * 30));
}

#[tokio::test]
async fn cache_test__integration_scenarios_handles_typical_api_request_caching_workflow() {
    let cache = mem();
    let key = Cache::build_key("GET", "/tmdb/movies/550", "");
    assert_eq!(cache.get(&key).await, None);
    let response = resp(r#"{"id": 550, "title": "Fight Club"}"#);
    cache.put(&key, &response, None).await;
    assert_eq!(cache.get(&key).await, Some(response));
}

#[tokio::test]
async fn cache_test__integration_scenarios_handles_different_api_endpoints_independently() {
    let cache = mem();
    let k1 = Cache::build_key("GET", "/tmdb/movies/550", "");
    let k2 = Cache::build_key("GET", "/tmdb/movies/551", "");
    let k3 = Cache::build_key("GET", "/tmdb/movies/search", "query=fight");
    cache.put(&k1, &resp("movie_550"), None).await;
    cache.put(&k2, &resp("movie_551"), None).await;
    cache.put(&k3, &resp("search_results"), None).await;
    assert_eq!(cache.get(&k1).await, Some(resp("movie_550")));
    assert_eq!(cache.get(&k2).await, Some(resp("movie_551")));
    assert_eq!(cache.get(&k3).await, Some(resp("search_results")));
}

#[tokio::test]
async fn cache_test__integration_scenarios_query_string_variations_create_different_cache_keys() {
    let cache = mem();
    let path = "/tmdb/movies/search";
    let k1 = Cache::build_key("GET", path, "query=matrix");
    let k2 = Cache::build_key("GET", path, "query=matrix&year=1999");
    let k3 = Cache::build_key("GET", path, "query=blade");
    cache.put(&k1, &resp("results_1"), None).await;
    cache.put(&k2, &resp("results_2"), None).await;
    cache.put(&k3, &resp("results_3"), None).await;
    assert_eq!(cache.get(&k1).await, Some(resp("results_1")));
    assert_eq!(cache.get(&k2).await, Some(resp("results_2")));
    assert_eq!(cache.get(&k3).await, Some(resp("results_3")));
}

// ── in_memory_test.exs ───────────────────────────────────────────────────────

fn small(n: usize) -> InMemory {
    InMemory::with_max_entries(n)
}

#[tokio::test]
async fn in_memory_test__get_1_and_put_3_returns_error_for_missing_keys() {
    assert_eq!(InMemory::new().get("nonexistent").await, None);
}

#[tokio::test]
async fn in_memory_test__get_1_and_put_3_stores_and_retrieves_values() {
    let c = InMemory::new();
    c.put("test_key", &resp("test_value"), MIN).await;
    assert_eq!(c.get("test_key").await, Some(resp("test_value")));
}

#[tokio::test]
async fn in_memory_test__get_1_and_put_3_stores_complex_data_structures() {
    let c = InMemory::new();
    let complex = CachedResponse {
        status: 404,
        headers: vec![
            (b"a".to_vec(), b"b".to_vec()),
            (b"c".to_vec(), b"d".to_vec()),
        ],
        body: Bytes::from_static(b"\x00\x01\xff"),
        ttl_ms: 9,
        stored_at_ms: -5,
    };
    c.put("complex", &complex, MIN).await;
    assert_eq!(c.get("complex").await, Some(complex));
}

#[tokio::test]
async fn in_memory_test__get_1_and_put_3_multiple_put_operations_to_same_key_updates_value() {
    let c = InMemory::new();
    c.put("key", &resp("value1"), MIN).await;
    assert_eq!(c.get("key").await, Some(resp("value1")));
    c.put("key", &resp("value2"), MIN).await;
    assert_eq!(c.get("key").await, Some(resp("value2")));
}

#[tokio::test]
async fn in_memory_test__get_1_and_put_3_stores_multiple_independent_keys() {
    let c = InMemory::new();
    for i in 1..=3 {
        c.put(&format!("key{i}"), &resp(&format!("value{i}")), MIN)
            .await;
    }
    for i in 1..=3 {
        assert_eq!(
            c.get(&format!("key{i}")).await,
            Some(resp(&format!("value{i}")))
        );
    }
}

#[tokio::test]
async fn in_memory_test__ttl_expiration_expired_entries_return_not_found() {
    let c = InMemory::new();
    c.put("short_lived", &resp("value"), Duration::from_millis(100))
        .await;
    assert_eq!(c.get("short_lived").await, Some(resp("value")));
    sleep(150).await;
    assert_eq!(c.get("short_lived").await, None);
}

#[tokio::test]
async fn in_memory_test__ttl_expiration_expired_entries_are_cleaned_up_on_access() {
    let c = InMemory::new();
    c.put("expired", &resp("value"), Duration::from_millis(50))
        .await;
    sleep(100).await;
    assert_eq!(c.get("expired").await, None);
    assert!(c.stats().await["misses"].as_u64().unwrap() > 0);
    assert_eq!(c.stats().await["size"], 0);
}

#[tokio::test]
async fn in_memory_test__ttl_expiration_entries_with_long_ttl_remain_accessible() {
    let c = InMemory::new();
    c.put("long_lived", &resp("value"), Duration::from_secs(10))
        .await;
    sleep(100).await;
    assert_eq!(c.get("long_lived").await, Some(resp("value")));
}

#[tokio::test]
async fn in_memory_test__clear_0_removes_all_entries() {
    let c = InMemory::new();
    for k in ["key1", "key2", "key3"] {
        c.put(k, &resp("v"), MIN).await;
    }
    c.clear().await;
    for k in ["key1", "key2", "key3"] {
        assert_eq!(c.get(k).await, None);
    }
}

#[tokio::test]
async fn in_memory_test__clear_0_cache_works_after_clear() {
    let c = InMemory::new();
    c.put("before_clear", &resp("value"), MIN).await;
    c.clear().await;
    c.put("after_clear", &resp("new_value"), MIN).await;
    assert_eq!(c.get("after_clear").await, Some(resp("new_value")));
}

#[tokio::test]
async fn in_memory_test__stats_0_tracks_hits_and_misses() {
    let c = InMemory::new();
    c.get("miss1").await;
    c.get("miss2").await;
    c.put("hit_key", &resp("value"), MIN).await;
    c.get("hit_key").await;
    c.get("hit_key").await;
    let s = c.stats().await;
    assert_eq!(s["adapter"], "in_memory");
    assert!(s["misses"].as_u64().unwrap() >= 2);
    assert!(s["hits"].as_u64().unwrap() >= 2);
    assert!(s["total_requests"].as_u64().unwrap() >= 4);
    assert!(is_float(&s["hit_rate_pct"]));
}

#[tokio::test]
async fn in_memory_test__stats_0_reports_cache_size_and_memory_usage() {
    let c = InMemory::new();
    for i in 1..=10 {
        c.put(&format!("key_{i}"), &resp(&format!("value_{i}")), MIN)
            .await;
    }
    let s = c.stats().await;
    assert_eq!(s["size"], 10);
    assert_eq!(s["max_entries"], 20_000);
    assert!(s["memory_mb"].is_number());
    assert!(s["memory_bytes"].is_number());
    assert!(is_float(&s["utilization_pct"]));
    assert!(s["utilization_pct"].as_f64().unwrap() > 0.0);
}

#[tokio::test]
async fn in_memory_test__stats_0_calculates_hit_rate_correctly() {
    let c = InMemory::new();
    c.get("miss").await;
    c.put("hit", &resp("value"), MIN).await;
    c.get("hit").await;
    let s = c.stats().await;
    assert!(s["hits"].as_u64().unwrap() >= 1);
    assert!(s["misses"].as_u64().unwrap() >= 1);
    assert!((s["hit_rate_pct"].as_f64().unwrap() - 50.0).abs() < f64::EPSILON);
}

#[tokio::test]
async fn in_memory_test__lru_eviction_evicts_oldest_entry_when_max_capacity_reached() {
    let c = InMemory::new();
    for i in 1..=100 {
        c.put(&format!("key_{i}"), &resp(&format!("value_{i}")), MIN)
            .await;
    }
    assert_eq!(c.stats().await["size"], 100);
    assert_eq!(c.get("key_1").await, Some(resp("value_1")));
    assert_eq!(c.get("key_100").await, Some(resp("value_100")));
}

#[tokio::test]
async fn in_memory_test__lru_eviction_evicts_entries_in_true_insertion_order_not_ets_hash_order() {
    let c = small(5);
    for i in 0..=9 {
        c.put(&format!("key_{i}"), &resp(&format!("value_{i}")), MIN)
            .await;
    }
    assert_eq!(c.stats().await["size"], 5);
    for i in 0..=4 {
        assert_eq!(c.get(&format!("key_{i}")).await, None, "key_{i}");
    }
    for i in 5..=9 {
        assert_eq!(
            c.get(&format!("key_{i}")).await,
            Some(resp(&format!("value_{i}"))),
            "key_{i}"
        );
    }
}

#[tokio::test]
async fn in_memory_test__lru_eviction_re_inserting_an_existing_key_refreshes_its_position_instead_of_leaking_a_stale_eviction_slot()
 {
    let c = small(3);
    c.put("a", &resp("1"), MIN).await;
    c.put("b", &resp("2"), MIN).await;
    c.put("c", &resp("3"), MIN).await;
    c.put("a", &resp("updated"), MIN).await;
    c.put("d", &resp("4"), MIN).await;
    assert_eq!(c.get("a").await, Some(resp("updated")));
    assert_eq!(c.get("b").await, None);
    assert_eq!(c.get("c").await, Some(resp("3")));
    assert_eq!(c.get("d").await, Some(resp("4")));
}

#[tokio::test]
async fn in_memory_test__lru_eviction_replacing_a_key_in_a_full_cache_evicts_nothing() {
    let c = small(3);
    c.put("a", &resp("1"), MIN).await;
    c.put("b", &resp("2"), MIN).await;
    c.put("c", &resp("3"), MIN).await;
    c.put("a", &resp("updated"), MIN).await;
    assert_eq!(c.stats().await["size"], 3);
    assert_eq!(c.get("a").await, Some(resp("updated")));
    assert_eq!(c.get("b").await, Some(resp("2")));
    assert_eq!(c.get("c").await, Some(resp("3")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn in_memory_test__concurrent_access_handles_concurrent_reads_and_writes() {
    let c = std::sync::Arc::new(InMemory::new());
    for i in 1..=10 {
        c.put(
            &format!("concurrent_{i}"),
            &resp(&format!("value_{i}")),
            MIN,
        )
        .await;
    }
    let tasks: Vec<_> = (1..=50)
        .map(|i| {
            let c = c.clone();
            tokio::spawn(async move {
                c.get(&format!("concurrent_{}", i % 10 + 1)).await;
                c.put(&format!("new_{i}"), &resp(&format!("value_{i}")), MIN)
                    .await;
                c.get(&format!("new_{i}")).await
            })
        })
        .collect();
    let mut done = 0;
    for t in tasks {
        assert!(t.await.unwrap().is_some());
        done += 1;
    }
    assert_eq!(done, 50);
    assert!(c.get("concurrent_1").await.is_some());
}

#[tokio::test]
async fn in_memory_test__automatic_cleanup_expired_entries_are_eventually_cleaned_up() {
    let c = InMemory::new();
    for i in 1..=10 {
        c.put(
            &format!("cleanup_{i}"),
            &resp("v"),
            Duration::from_millis(100),
        )
        .await;
    }
    assert_eq!(c.stats().await["size"], 10);
    sleep(200).await;
    c.get("cleanup_1").await;
    assert!(c.stats().await["size"].as_u64().unwrap() < 10);
    // The periodic sweep removes the rest.
    c.cleanup_expired();
    assert_eq!(c.stats().await["size"], 0);
}

// ── settling_test.exs ────────────────────────────────────────────────────────

const TVDB_SEASON_KEY: &str = "GET:/tvdb/seasons/2247557/extended:meta=translations";
const TVDB_EPISODE_KEY: &str = "GET:/tvdb/episodes/11767188/extended:meta=translations";
const TMDB_SEASON_KEY: &str = "GET:/tmdb/tv/shows/97546/4:";
const SIX_HOURS: Option<Duration> = Some(Duration::from_hours(6));

fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 9, 14).unwrap()
}

fn tvdb_season(episodes: &serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"data": {"id": 1, "episodes": episodes}})).unwrap()
}

fn settle(key: &str, body: &[u8]) -> Option<Duration> {
    settling::ttl(key, body, today())
}

fn json(v: &serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap()
}

#[test]
fn settling_test__tvdb_season_an_upcoming_placeholder_episode_makes_the_season_settling() {
    let body = tvdb_season(&serde_json::json!([{"aired": "2026-09-23", "name": "TBA "}]));
    assert_eq!(settle(TVDB_SEASON_KEY, &body), SIX_HOURS);
}

#[test]
fn settling_test__tvdb_season_an_episode_aired_14_days_ago_still_counts() {
    let body = tvdb_season(&serde_json::json!([{"aired": "2026-08-31", "name": "Harbor Lights"}]));
    assert_eq!(settle(TVDB_SEASON_KEY, &body), SIX_HOURS);
}

#[test]
fn settling_test__tvdb_season_a_season_whose_episodes_all_aired_more_than_14_days_ago_keeps_the_path_ttl()
 {
    let body = tvdb_season(&serde_json::json!([{"aired": "2026-08-30", "name": "Harbor Lights"}]));
    assert_eq!(settle(TVDB_SEASON_KEY, &body), None);
}

#[test]
fn settling_test__tvdb_season_an_undated_placeholder_episode_is_settling() {
    let body = tvdb_season(&serde_json::json!([{"aired": null, "name": "TBA"}]));
    assert_eq!(settle(TVDB_SEASON_KEY, &body), SIX_HOURS);
}

#[test]
fn settling_test__tvdb_season_an_undated_special_with_a_real_name_is_not_settling() {
    let body = tvdb_season(&serde_json::json!([{"aired": null, "name": "Behind the Lighthouse"}]));
    assert_eq!(settle(TVDB_SEASON_KEY, &body), None);
}

#[test]
fn settling_test__tvdb_season_an_undated_episode_with_a_blank_or_numbered_placeholder_name_is_settling()
 {
    let blank = tvdb_season(&serde_json::json!([{"aired": null, "name": ""}]));
    let numbered = tvdb_season(&serde_json::json!([{"aired": null, "name": "Episode #8"}]));
    assert_eq!(settle(TVDB_SEASON_KEY, &blank), SIX_HOURS);
    assert_eq!(settle(TVDB_SEASON_KEY, &numbered), SIX_HOURS);
}

#[test]
fn settling_test__tvdb_season_an_old_episode_still_named_tba_keeps_the_path_ttl() {
    let body = tvdb_season(&serde_json::json!([{"aired": "2019-03-01", "name": "TBA"}]));
    assert_eq!(settle(TVDB_SEASON_KEY, &body), None);
}

#[test]
fn settling_test__tvdb_episode_an_upcoming_episode_is_settling_an_old_one_is_not() {
    let upcoming = json(&serde_json::json!({"data": {"aired": "2026-09-23", "name": "TBA "}}));
    let old = json(&serde_json::json!({"data": {"aired": "2019-03-01", "name": "Quiet Tide"}}));
    assert_eq!(settle(TVDB_EPISODE_KEY, &upcoming), SIX_HOURS);
    assert_eq!(settle(TVDB_EPISODE_KEY, &old), None);
}

#[test]
fn settling_test__tmdb_season_a_numbered_placeholder_airing_next_week_is_settling_a_finished_season_is_not()
 {
    let upcoming =
        json(&serde_json::json!({"episodes": [{"air_date": "2026-09-22", "name": "Episode 8"}]}));
    let finished =
        json(&serde_json::json!({"episodes": [{"air_date": "2019-03-01", "name": "Quiet Tide"}]}));
    assert_eq!(settle(TMDB_SEASON_KEY, &upcoming), SIX_HOURS);
    assert_eq!(settle(TMDB_SEASON_KEY, &finished), None);
}

#[test]
fn settling_test__tmdb_season_an_old_episode_still_named_episode_8_keeps_the_path_ttl() {
    let body =
        json(&serde_json::json!({"episodes": [{"air_date": "2019-03-01", "name": "Episode 8"}]}));
    assert_eq!(settle(TMDB_SEASON_KEY, &body), None);
}

#[test]
fn settling_test__anything_else_other_paths_keep_their_ttl_even_with_an_upcoming_episode_in_the_body()
 {
    let body = tvdb_season(&serde_json::json!([{"aired": "2026-09-23", "name": "TBA"}]));
    assert_eq!(settle("GET:/tvdb/series/1/extended:", &body), None);
    assert_eq!(settle("GET:/tmdb/tv/shows/97546:", &body), None);
    assert_eq!(settle("GET:/tmdb/tv/shows/97546/images:", &body), None);
}

#[test]
fn settling_test__anything_else_an_undecodable_or_unexpected_body_keeps_the_path_ttl() {
    assert_eq!(settle(TVDB_SEASON_KEY, b"not json"), None);
    assert_eq!(
        settle(TVDB_SEASON_KEY, &json(&serde_json::json!([1, 2]))),
        None
    );
    assert_eq!(
        settle(
            TVDB_SEASON_KEY,
            &json(&serde_json::json!({"data": {"episodes": "nope"}}))
        ),
        None
    );
}

// ── redis_test.exs ───────────────────────────────────────────────────────────

fn redis_cache(url: &str) -> (RedisCache, RedisHandle) {
    let handle = RedisHandle::from_url(url).unwrap();
    (RedisCache::new(handle.clone()), handle)
}

#[tokio::test]
async fn redis_test__graceful_failure_behavior_operations_return_appropriate_errors_when_redis_is_unavailable()
 {
    let cache = RedisCache::new(closed_handle());
    assert!(cache.try_get(&unique("nonexistent_key")).await.is_err());
    assert_eq!(cache.get(&unique("nonexistent_key")).await, None);
}

#[tokio::test]
async fn redis_test__graceful_failure_behavior_stats_returns_valid_structure_even_if_redis_unavailable()
 {
    let stats = RedisCache::new(closed_handle()).stats().await;
    assert!(stats.is_object());
    assert_eq!(stats["adapter"], "redis");
    assert_eq!(stats["connected"], false);
    assert!(stats["hits"].is_u64());
    assert!(stats["misses"].is_u64());
    assert!(stats["hit_rate_pct"].is_number());
}

#[tokio::test]
async fn redis_test__redis_integration_stores_and_retrieves_values_with_erlang_term_serialization()
{
    let Some(redis) = OwnRedis::start().await else {
        return;
    };
    let url = redis.url();
    let (cache, _) = redis_cache(&url);
    let key = unique("test_key");
    let _c = Cleanup(url.clone(), vec![key.clone()]);
    let value = resp(r#"{"key":"value","nested":{"data":[1,2,3]}}"#);
    cache.put(&key, &value, MIN).await;
    assert_eq!(cache.get(&key).await, Some(value));
}

#[tokio::test]
async fn redis_test__redis_integration_handles_complex_data_structures_with_tuples() {
    let Some(redis) = OwnRedis::start().await else {
        return;
    };
    let url = redis.url();
    let (cache, _) = redis_cache(&url);
    let key = unique("complex_key");
    let _c = Cleanup(url.clone(), vec![key.clone()]);
    let value = CachedResponse {
        status: 200,
        headers: vec![
            (b"content-type".to_vec(), b"application/json".to_vec()),
            (b"cache-control".to_vec(), b"max-age=0".to_vec()),
        ],
        body: Bytes::from_static(br#"{"id": 1, "name": "Test"}"#),
        ttl_ms: 60_000,
        stored_at_ms: 1_700_000_000_000,
    };
    cache.put(&key, &value, MIN).await;
    assert_eq!(cache.get(&key).await, Some(value));
}

#[tokio::test]
async fn redis_test__redis_integration_respects_ttl_expiration() {
    let Some(redis) = OwnRedis::start().await else {
        return;
    };
    let url = redis.url();
    let (cache, _) = redis_cache(&url);
    let key = unique("short_ttl");
    let _c = Cleanup(url.clone(), vec![key.clone()]);
    cache
        .put(&key, &resp("value"), Duration::from_secs(1))
        .await;
    assert_eq!(cache.get(&key).await, Some(resp("value")));
    sleep(1_100).await;
    assert_eq!(cache.get(&key).await, None);
}

#[tokio::test]
async fn redis_test__redis_integration_uses_proper_key_prefixing() {
    let Some(redis) = OwnRedis::start().await else {
        return;
    };
    let url = redis.url();
    let (cache, handle) = redis_cache(&url);
    let key = unique("prefixed_key");
    let _c = Cleanup(url.clone(), vec![key.clone()]);
    cache.put(&key, &resp("value"), MIN).await;
    assert_eq!(cache.get(&key).await, Some(resp("value")));
    assert!(
        raw_get(&handle, &format!("metadata_relay:{key}"))
            .await
            .is_some()
    );
    assert!(raw_get(&handle, &key).await.is_none());
}

#[tokio::test]
async fn redis_test__redis_integration_tracks_hits_and_misses_correctly() {
    let Some(redis) = OwnRedis::start().await else {
        return;
    };
    let url = redis.url();
    let (cache, _) = redis_cache(&url);
    let hit_key = unique("hit_key");
    let _c = Cleanup(url.clone(), vec![hit_key.clone()]);
    let initial = cache.stats().await;
    cache.get(&unique("nonexistent")).await;
    cache.put(&hit_key, &resp("value"), MIN).await;
    cache.get(&hit_key).await;
    cache.get(&hit_key).await;
    let fin = cache.stats().await;
    assert_eq!(fin["adapter"], "redis");
    assert_eq!(fin["connected"], true);
    assert!(fin["misses"].as_u64().unwrap() > initial["misses"].as_u64().unwrap());
    assert!(fin["hits"].as_u64().unwrap() >= initial["hits"].as_u64().unwrap() + 2);
}

#[tokio::test]
async fn redis_test__redis_integration_clear_removes_all_metadata_relay_entries() {
    let Some(redis) = OwnRedis::start().await else {
        return;
    };
    let url = redis.url();
    let (cache, handle) = redis_cache(&url);
    let keys: Vec<String> = (1..=3)
        .map(|i| unique(&format!("clear_test_key{i}")))
        .collect();
    let _c = Cleanup(url.clone(), keys.clone());
    for (i, k) in keys.iter().enumerate() {
        cache.put(k, &resp(&format!("value{i}")), MIN).await;
    }
    // A key outside the prefix survives.
    let outside = unique("clear_outside");
    handle.setex_raw(&outside, 60, b"x").await.unwrap();
    assert!(cache.get(&keys[0]).await.is_some());
    cache.clear().await;
    for k in &keys {
        assert_eq!(cache.get(k).await, None);
    }
    assert_eq!(raw_get(&handle, &outside).await.as_deref(), Some(&b"x"[..]));
    handle.del(&outside).await.unwrap();
}

#[tokio::test]
async fn redis_test__redis_integration_reports_redis_memory_stats_when_connected() {
    let Some(redis) = OwnRedis::start().await else {
        return;
    };
    let url = redis.url();
    let (cache, _) = redis_cache(&url);
    let stats = cache.stats().await;
    assert_eq!(stats["adapter"], "redis");
    assert_eq!(stats["connected"], true);
    assert!(stats.is_object());
}

// ── Redis compatibility and fallback ─────────────────────────────────────────

#[tokio::test]
async fn redis_value_is_elixir_etf() {
    let Some(redis) = OwnRedis::start().await else {
        return;
    };
    let url = redis.url();
    let handle = RedisHandle::from_url(&url).unwrap();
    let cache = Cache::new(Some(handle.clone()));
    let key = unique("GET:/tmdb/movies/603:");
    let _c = Cleanup(url.clone(), vec![key.clone()]);
    let value = resp(r#"{"id":603}"#);
    cache.put(&key, &value, Some(Duration::from_mins(2))).await;
    let raw = raw_get(&handle, &format!("metadata_relay:{key}"))
        .await
        .unwrap();
    assert_eq!(raw, etf::encode(&value));
    assert_eq!(cache.get(&key).await, Some(value));
    let ttl: i64 = {
        let mut c = redis::Client::open(url.as_str())
            .unwrap()
            .get_multiplexed_async_connection()
            .await
            .unwrap();
        redis::cmd("TTL")
            .arg(format!("metadata_relay:{key}"))
            .query_async(&mut c)
            .await
            .unwrap()
    };
    assert!((100..=120).contains(&ttl), "SETEX seconds, got {ttl}");
}

#[tokio::test]
async fn redis_foreign_values_are_misses() {
    let Some(redis) = OwnRedis::start().await else {
        return;
    };
    let url = redis.url();
    let (cache, handle) = redis_cache(&url);
    let key = unique("garbage");
    let _c = Cleanup(url.clone(), vec![key.clone()]);
    handle
        .setex_raw(&format!("metadata_relay:{key}"), 60, b"not etf")
        .await
        .unwrap();
    assert_eq!(cache.get(&key).await, None);
    // A status that is not an HTTP status is a miss too.
    let mut bad = resp("x");
    bad.status = 1000;
    handle
        .setex_raw(&format!("metadata_relay:{key}"), 60, &etf::encode(&bad))
        .await
        .unwrap();
    assert_eq!(cache.get(&key).await, None);
}

#[tokio::test]
async fn redis_failure_falls_back_to_memory() {
    let cache = Cache::new(Some(closed_handle()));
    let started = std::time::Instant::now();
    let value = resp("from memory");
    cache.put("GET:/a:", &value, None).await;
    assert_eq!(cache.get("GET:/a:").await, Some(value));
    assert_eq!(cache.get("GET:/missing:").await, None);
    cache.clear().await;
    assert_eq!(cache.get("GET:/a:").await, None);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "a down Redis must not slow the cache: {:?}",
        started.elapsed()
    );
}

// ── Redis lost mid-run (final review I2) ─────────────────────────────────────

/// The bound a cache call may take while Redis is gone or hung.
const OUTAGE_BOUND: Duration = Duration::from_millis(1500);

async fn timed<T>(what: &str, fut: impl Future<Output = T>) -> T {
    let started = std::time::Instant::now();
    let out = fut.await;
    let took = started.elapsed();
    assert!(
        took < OUTAGE_BOUND,
        "{what} took {took:?} during the outage"
    );
    out
}

/// Exercises get and put against a Redis that stopped answering, for longer
/// than the breaker stays open, so a retry against the dead server is timed
/// too.
async fn cache_answers_from_memory(cache: &Cache, round: &str) {
    let started = std::time::Instant::now();
    let mut n = 0;
    while started.elapsed() < mydia_relay::cache::redis::BREAKER_OPEN_FOR * 2 {
        let key = format!("GET:/{round}/{n}:");
        let value = resp(&format!("{round} {n}"));
        timed("put", cache.put(&key, &value, None)).await;
        assert_eq!(timed("get", cache.get(&key)).await, Some(value));
        assert_eq!(
            timed("get miss", cache.get("GET:/never-stored:")).await,
            None
        );
        n += 1;
        sleep(150).await;
    }
}

#[tokio::test]
async fn redis_killed_after_warm_up_cache_falls_back_fast_and_recovers() {
    let Some(mut server) = OwnRedis::start().await else {
        return;
    };
    let handle = RedisHandle::from_url(&server.url()).unwrap();
    let cache = Cache::new(Some(handle.clone()));
    // Warm: the connection exists and values go to Redis.
    let warm = resp("warm");
    cache.put("GET:/warm:", &warm, None).await;
    assert!(
        raw_get(&handle, "metadata_relay:GET:/warm:")
            .await
            .is_some()
    );
    assert_eq!(cache.get("GET:/warm:").await, Some(warm));

    server.kill();
    cache_answers_from_memory(&cache, "killed").await;

    // Back again: once the breaker closes, values go to Redis again.
    server.restart().await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        cache.put("GET:/after:", &resp("after"), None).await;
        if handle
            .get_raw("metadata_relay:GET:/after:")
            .await
            .ok()
            .flatten()
            .is_some()
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the cache never went back to Redis"
        );
        sleep(200).await;
    }
}

#[tokio::test]
async fn redis_hung_after_warm_up_cache_falls_back_fast() {
    let Some(server) = OwnRedis::start().await else {
        return;
    };
    let handle = RedisHandle::from_url(&server.url()).unwrap();
    let cache = Cache::new(Some(handle.clone()));
    cache.put("GET:/warm:", &resp("warm"), None).await;
    assert!(
        raw_get(&handle, "metadata_relay:GET:/warm:")
            .await
            .is_some()
    );

    // The server holds every command for 6 s: connected, but silent.
    server.cmd(&["CLIENT", "PAUSE", "6000", "ALL"]).await;
    cache_answers_from_memory(&cache, "hung").await;
}

#[test]
fn parse_redis_url_cases() {
    let opts = |host: &str, port: u16, pw: Option<&str>| RedisOpts {
        host: host.into(),
        port,
        password: pw.map(Into::into),
    };
    assert_eq!(parse_url("redis://:pw@h:1"), Ok(opts("h", 1, Some("pw"))));
    assert_eq!(
        parse_url("rediss://u:pw@h"),
        Ok(opts("h", 6379, Some("pw")))
    );
    assert_eq!(parse_url("redis://h"), Ok(opts("h", 6379, None)));
    assert_eq!(parse_url("redis://pw@h"), Ok(opts("h", 6379, Some("pw"))));
    assert_eq!(parse_url("redis://h:6380/2"), Ok(opts("h", 6380, None)));
    assert_eq!(parse_url("redis://"), Ok(opts("localhost", 6379, None)));
    assert_eq!(parse_url("http://h"), Err(()));
    assert_eq!(parse_url("h:6379"), Err(()));
    assert_eq!(parse_url("not a url"), Err(()));
}

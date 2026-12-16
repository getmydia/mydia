//! Response cache (the codec lives here; the adapter arrives with the cache task).

pub mod etf;

use bytes::Bytes;

/// The term `Cache.Redis` stores: `%{status, headers, body, ttl_ms, stored_at_ms}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedResponse {
    pub status: u32,
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    pub body: Bytes,
    pub ttl_ms: u64,
    pub stored_at_ms: i64,
}

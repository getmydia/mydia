//! A search result in the one shape that all three engines are compared in.

use mydia_downloads::clients::torrent_hash::info_hash_from_url;
use mydia_indexers::SearchResult;
use serde::Serialize;
use serde_json::Value;

use crate::metrics::Failure;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Release {
    pub title: String,
    /// `None` when unknown, which engines also report as 0.
    pub size: Option<u64>,
    /// Lowercase hex.
    pub info_hash: Option<String>,
    /// What a grab starts from. Not written to the results: Prowlarr's carries
    /// its API key.
    #[serde(skip)]
    pub link: Option<String>,
}

impl From<SearchResult> for Release {
    fn from(result: SearchResult) -> Self {
        Self {
            title: result.title,
            size: u64::try_from(result.size).ok().filter(|size| *size > 0),
            info_hash: info_hash_from_url(&result.download_url),
            link: Some(result.download_url).filter(|link| !link.is_empty()),
        }
    }
}

impl Release {
    pub fn link(&self) -> Result<&str, Failure> {
        self.link
            .as_deref()
            .ok_or_else(|| Failure::new("no_link", "the release has no link"))
    }

    /// A release of Prowlarr's `GET /api/v1/search`.
    #[must_use]
    pub fn from_prowlarr(json: &Value) -> Self {
        let text = |key: &str| {
            json[key]
                .as_str()
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        Self {
            title: text("title").unwrap_or_default(),
            size: json["size"].as_u64().filter(|size| *size > 0),
            // Read as a magnet's, so that base32 becomes hex.
            info_hash: text("infoHash")
                .and_then(|hash| info_hash_from_url(&format!("magnet:?xt=urn:btih:{hash}"))),
            link: text("downloadUrl").or_else(|| text("magnetUrl")),
        }
    }
}

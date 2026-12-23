//! The real Prowlarr that the engines are measured against.

use std::time::Duration;

use anyhow::bail;
use mydia_net::{Client, RawReply, RawRequest};
use serde_json::{Value, json};

use crate::corpus::Settings;
use crate::grab;
use crate::metrics::Failure;
use crate::release::Release;

/// What `docker-compose.yml` runs, and what the Prowlarr-based engine is built
/// from.
pub const PINNED_VERSION: &str = "2.6.5.5623";

/// The most releases that any engine is asked for.
pub const RESULT_LIMIT: u32 = 1000;

/// Prowlarr contacts the tracker before it answers.
const TIMEOUT: Duration = Duration::from_mins(2);

pub struct Oracle {
    net: Client,
    base: String,
    key: String,
}

impl Oracle {
    #[must_use]
    pub fn new(net: Client, base: &str, key: String) -> Self {
        Self {
            net,
            base: base.trim_end_matches('/').to_owned(),
            key,
        }
    }

    /// Fails with what to do about it unless the pinned Prowlarr answers. To be
    /// called before any tracker is contacted.
    pub async fn check(&self) -> anyhow::Result<()> {
        let request = self.get("/api/v1/system/status");
        let Ok(reply) = self.net.raw(request).await else {
            bail!(
                "Prowlarr does not answer at {}. Start it with `docker compose -f \
                 bench/cardigann/docker-compose.yml up -d` and give it a moment.",
                self.base
            );
        };
        match reply.status {
            200 => {}
            401 => bail!(
                "Prowlarr refused the API key. Its own is in <ApiKey> of \
                 bench/cardigann/data/config.xml."
            ),
            status => {
                bail!("Prowlarr answered HTTP {status}. It may still be starting: try again.")
            }
        }
        let body: Value = serde_json::from_slice(&reply.body).unwrap_or_default();
        match body["version"].as_str() {
            Some(PINNED_VERSION) => Ok(()),
            version => bail!(
                "Prowlarr is version {}, and the benchmark compares with {PINNED_VERSION}. \
                 Start the one in bench/cardigann/docker-compose.yml.",
                version.unwrap_or("unknown")
            ),
        }
    }

    /// The id of Prowlarr's indexer for a definition, which is created when
    /// there is none. One that exists keeps its settings.
    pub async fn ensure_indexer(&self, id: &str, settings: &Settings) -> Result<i64, Failure> {
        let existing = self.json(self.get("/api/v1/indexer")).await?;
        if let Some(indexer) = by_definition(&existing, id) {
            return indexer_id(indexer);
        }
        let schema = self.json(self.get("/api/v1/indexer/schema")).await?;
        let mut indexer = by_definition(&schema, id)
            .cloned()
            .ok_or_else(|| Failure::new("not_in_prowlarr", "Prowlarr has no such definition"))?;
        for field in indexer["fields"].as_array_mut().into_iter().flatten() {
            let value = field["name"].as_str().and_then(|name| settings.get(name));
            if let Some(value) = value {
                field["value"] = json!(value);
            }
        }
        indexer["enable"] = json!(true);
        indexer["appProfileId"] = json!(1);
        let url = format!("{}/api/v1/indexer", self.base);
        let request = RawRequest::post_json(url, indexer, TIMEOUT).header("x-api-key", &self.key);
        indexer_id(&self.json(request).await?)
    }

    pub async fn search(&self, indexer: i64, term: &str) -> Result<Vec<Release>, Failure> {
        let request = self
            .get("/api/v1/search")
            .query("query", term)
            .query("type", "search")
            .query("indexerIds", indexer.to_string())
            .query("limit", RESULT_LIMIT.to_string());
        let found = self.json(request).await?;
        let releases = found.as_array().ok_or_else(unexpected)?;
        Ok(releases.iter().map(Release::from_prowlarr).collect())
    }

    /// The torrent that Prowlarr hands out for one of its releases.
    pub async fn info_hash(&self, release: &Release) -> Result<String, Failure> {
        let link = release
            .link
            .as_deref()
            .ok_or_else(|| Failure::new("no_link", "the release has no link"))?;
        grab::info_hash(&self.net, link).await
    }

    fn get(&self, path: &str) -> RawRequest {
        RawRequest::get(format!("{}{path}", self.base), TIMEOUT).header("x-api-key", &self.key)
    }

    async fn json(&self, request: RawRequest) -> Result<Value, Failure> {
        let reply = self
            .net
            .raw(request)
            .await
            .map_err(|error| grab::net_failure(&error))?;
        if !(200..300).contains(&reply.status) {
            return Err(refusal(&reply));
        }
        serde_json::from_slice(&reply.body).map_err(|_| unexpected())
    }
}

fn by_definition<'a>(indexers: &'a Value, id: &str) -> Option<&'a Value> {
    indexers
        .as_array()?
        .iter()
        .find(|indexer| indexer["definitionName"] == id)
}

fn indexer_id(indexer: &Value) -> Result<i64, Failure> {
    indexer["id"].as_i64().ok_or_else(unexpected)
}

fn unexpected() -> Failure {
    Failure::new("unexpected_answer", "Prowlarr's answer could not be read")
}

/// The status and Prowlarr's message, without the values that it repeats.
fn refusal(reply: &RawReply) -> Failure {
    let body: Value = serde_json::from_slice(&reply.body).unwrap_or_default();
    let message = body[0]["errorMessage"]
        .as_str()
        .or_else(|| body["message"].as_str());
    let status = format!("HTTP {}", reply.status);
    let detail = message.map_or_else(|| status.clone(), |text| format!("{status}: {text}"));
    Failure::new("http", detail)
}

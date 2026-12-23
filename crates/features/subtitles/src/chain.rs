//! `Mydia.Subtitles.ProviderChain`: every eligible enabled provider is
//! searched at once, each under its own deadline, and the results merged.
//! Every provider's outcome is reported next to the results.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::health::Health;
use crate::provider_configs::ProviderConfig;
use crate::providers::{
    self, ProviderCtx, ProviderError, ProviderType, SearchParams, SearchResult,
};

/// A result as the chain tagged it with the provider that produced it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tagged {
    #[serde(flatten)]
    pub result: SearchResult,
    pub provider_id: String,
    pub provider_type: ProviderType,
    /// The upstream a proxy reached, else the configured name.
    pub provider_name: String,
    pub provider_priority: i32,
}

/// One provider's outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderStatus {
    pub name: String,
    pub quota_remaining: Option<i32>,
    pub quota_total: Option<i32>,
    /// `None` when the provider answered.
    pub error: Option<String>,
}

/// What a chain search returns: never an error.
#[derive(Debug, Clone, Default)]
pub struct ChainResult {
    pub results: Vec<Tagged>,
    pub providers: Vec<ProviderStatus>,
}

/// `ProviderChain.search/1` over `configs` (the enabled ones).
pub async fn search(
    ctx: &ProviderCtx,
    health: &Health,
    configs: Vec<ProviderConfig>,
    params: &SearchParams,
) -> ChainResult {
    let configs: Vec<ProviderConfig> = configs
        .into_iter()
        .filter(|c| health.available(c.kind) && params.eligible(c.kind.capabilities()))
        .collect();
    let tasks: Vec<_> = configs
        .iter()
        .map(|config| {
            let (ctx, provider, params) = (ctx.clone(), config.clone(), params.clone());
            let deadline = config.timeout();
            let handle =
                tokio::spawn(async move { providers::search(&ctx, &provider, &params).await });
            (deadline, handle)
        })
        .collect();
    let started = tokio::time::Instant::now();
    let mut outcomes = Vec::with_capacity(tasks.len());
    for (config, (deadline, mut handle)) in configs.into_iter().zip(tasks) {
        let outcome = match tokio::time::timeout_at(started + deadline, &mut handle).await {
            Ok(Ok(result)) => result,
            Ok(Err(join)) => {
                tracing::warn!(provider = config.name, reason = %join, "Subtitle provider crashed");
                Err(ProviderError::Crashed)
            }
            Err(_) => {
                handle.abort();
                tracing::warn!(
                    provider = config.name,
                    "Subtitle provider exceeded its deadline"
                );
                Err(ProviderError::Timeout)
            }
        };
        outcomes.push((config, outcome));
    }

    let mut results = Vec::new();
    let mut providers = Vec::new();
    for (config, outcome) in outcomes {
        let error = match outcome {
            Ok(found) => {
                health.record_success(config.kind);
                results.extend(found.into_iter().map(|result| Tagged {
                    provider_name: result.origin.clone().unwrap_or_else(|| config.name.clone()),
                    provider_id: config.id.clone(),
                    provider_type: config.kind,
                    provider_priority: config.priority,
                    result,
                }));
                None
            }
            Err(reason) => {
                health.record_failure(config.kind);
                Some(reason.describe())
            }
        };
        providers.push(ProviderStatus {
            name: config.name,
            quota_remaining: config.quota_remaining,
            quota_total: config.quota_total,
            error,
        });
    }
    ChainResult {
        results: dedupe(results),
        providers,
    }
}

/// Highest priority first, then the first copy of each subtitle hash (or
/// of `(file_id, language)` when there is none).
fn dedupe(mut results: Vec<Tagged>) -> Vec<Tagged> {
    results.sort_by_key(|r| std::cmp::Reverse(r.provider_priority));
    let mut seen = HashSet::new();
    results.retain(|r| {
        let key = if r.result.subtitle_hash.is_empty() {
            format!("{}\u{0}{}", r.result.file_id, r.result.language)
        } else {
            r.result.subtitle_hash.clone()
        };
        seen.insert(key)
    });
    results
}

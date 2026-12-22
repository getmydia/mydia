//! `Mydia.Downloads.SeedingLimits`: pushes a tracker's seeding goal into the
//! download client at grab, so the client itself stops seeding once the goal
//! is met.
//!
//! Best effort: a failure is logged and the grab goes on. The removal guard
//! (`ClientRemoval.terms_met?/2`) applies either way, so a client that
//! refused or ignored the limits still keeps the torrent until the goal is
//! met.

use mydia_indexers::model::TrackerTerms;

use crate::clients::{AdapterConfig, ClientError, DownloadClient};

/// The result of a push (`SeedingLimits.push/4`): `:ok`, `:skipped` when the
/// terms set neither limit, `:unsupported` when the adapter takes no limits,
/// or the logged error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushOutcome {
    Ok,
    Skipped,
    Unsupported,
    Failed(String),
}

/// `SeedingLimits.push/4`: send `terms`' minimum ratio and seed time to the
/// torrent `client_id`.
pub async fn push(
    adapter: &dyn DownloadClient,
    config: &AdapterConfig,
    client_id: &str,
    terms: Option<&TrackerTerms>,
) -> PushOutcome {
    let Some((ratio, seed_time)) = limits(terms) else {
        return PushOutcome::Skipped;
    };
    match adapter
        .set_share_limits(config, client_id, ratio, seed_time)
        .await
    {
        Ok(()) => {
            tracing::info!(
                %client_id,
                ?ratio,
                ?seed_time,
                "Pushed tracker share limits to the download client"
            );
            PushOutcome::Ok
        }
        Err(ClientError::Unsupported(_)) => PushOutcome::Unsupported,
        Err(error) => {
            tracing::warn!(
                %client_id,
                %error,
                "Could not push tracker share limits; the removal guard still applies"
            );
            PushOutcome::Failed(error.to_string())
        }
    }
}

fn limits(terms: Option<&TrackerTerms>) -> Option<(Option<f64>, Option<i64>)> {
    let terms = terms?;
    if terms.minimum_ratio.is_none() && terms.minimum_seed_time.is_none() {
        return None;
    }
    Some((terms.minimum_ratio, terms.minimum_seed_time))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terms_without_a_limit_are_skipped() {
        assert!(limits(None).is_none());
        assert!(limits(Some(&TrackerTerms::default())).is_none());
        let terms = TrackerTerms {
            minimum_ratio: Some(2.0),
            ..TrackerTerms::default()
        };
        assert_eq!(limits(Some(&terms)), Some((Some(2.0), None)));
    }
}

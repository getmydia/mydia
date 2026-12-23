//! Which engines each library tracker was verified on
//! (`Mydia.Indexers.Cardigann.EngineSupport`).
//!
//! `cardigann-bench --write-support` (`bench/cardigann`) writes the data: an
//! engine is verified on a tracker when it returned results and agreed with a
//! real Prowlarr on every query Prowlarr had results for. A tracker that is not
//! listed is not verified, which does not mean that it is broken.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use super::prowlarr::EngineKind;

const BUNDLED: &str = include_str!("engine_support.json");

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineSupport {
    /// The day of the benchmark run, `None` before the first one.
    pub verified_on: Option<NaiveDate>,
    pub prowlarr_version: String,
    /// The `Prowlarr/Indexers` commit the definitions came from.
    pub definitions_commit: String,
    /// By the id a definition gives itself.
    pub verified: BTreeMap<String, Vec<EngineKind>>,
}

impl EngineSupport {
    /// The data this build carries.
    pub fn bundled() -> &'static Self {
        static SUPPORT: LazyLock<EngineSupport> = LazyLock::new(|| {
            serde_json::from_str(BUNDLED).unwrap_or_else(|error| {
                // Only badges are lost, so the server goes on. A test reads the file.
                tracing::error!(%error, "Could not read the verified Cardigann engines");
                EngineSupport::default()
            })
        });
        &SUPPORT
    }

    #[must_use]
    pub fn verified_engines(&self, indexer_id: &str) -> &[EngineKind] {
        self.verified.get(indexer_id).map_or(&[], Vec::as_slice)
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    reason = "test: an unreadable file must fail the test"
)]
mod tests {
    use super::*;

    fn data(verified: &str) -> String {
        format!(
            r#"{{"verified_on": "2026-01-02", "prowlarr_version": "1",
                "definitions_commit": "abc", "verified": {verified}}}"#
        )
    }

    #[test]
    fn the_bundled_data_parses_and_lists_no_engine_twice() {
        let support: EngineSupport = serde_json::from_str(BUNDLED).unwrap();
        for (id, engines) in &support.verified {
            let mut unique = engines.clone();
            unique.sort();
            unique.dedup();
            assert!(!engines.is_empty(), "{id} names no engine");
            assert_eq!(unique.len(), engines.len(), "{id} names an engine twice");
        }
        assert_eq!(support.verified.is_empty(), support.verified_on.is_none());
    }

    #[test]
    fn an_unknown_engine_is_refused() {
        assert!(serde_json::from_str::<EngineSupport>(&data(r#"{"a": ["builtin"]}"#)).is_ok());
        assert!(serde_json::from_str::<EngineSupport>(&data(r#"{"a": ["jackett"]}"#)).is_err());
    }

    #[test]
    fn a_listed_definition_has_its_engines_and_an_unknown_one_has_none() {
        let support: EngineSupport =
            serde_json::from_str(&data(r#"{"a": ["builtin", "prowlarr"]}"#)).unwrap();
        assert_eq!(
            support.verified_engines("a"),
            [EngineKind::Builtin, EngineKind::Prowlarr]
        );
        assert!(support.verified_engines("b").is_empty());
    }
}

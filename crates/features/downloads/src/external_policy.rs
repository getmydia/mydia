//! `Mydia.Downloads.ExternalPolicy`: what Mydia does with a torrent sitting in
//! a download client it did not add.

use std::collections::HashSet;

use crate::model::{ClientConfig, ClientType, DownloadStatus};

/// The mode actually in force for a client, with `auto` resolved
/// (`ExternalPolicy.effective_mode/1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectiveMode {
    Adopt,
    CategoryOnly,
    Ignore,
}

/// Why a torrent was or was not adopted (`ExternalPolicy.decision/2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Adopt,
    ExcludedByCategory,
    ExcludedByIgnore,
}

/// Whether this client type reports a category or label Mydia can read back
/// (`DownloadClientConfig.category_capable_types/0`).
#[must_use]
pub fn supports_categories(client_type: ClientType) -> bool {
    client_type.category_capable()
}

/// Every category configured for a client, from the per-content-type map and
/// the legacy single field, dropping blank values
/// (`ExternalPolicy.configured_categories/1`).
#[must_use]
pub fn configured_categories(config: &ClientConfig) -> HashSet<String> {
    let mut categories = HashSet::new();
    if let Some(category) = config.category.as_deref() {
        insert_trimmed(&mut categories, category);
    }
    if let Some(values) = config.categories.as_object() {
        for value in values.values() {
            if let Some(category) = value.as_str() {
                insert_trimmed(&mut categories, category);
            }
        }
    }
    categories
}

fn insert_trimmed(categories: &mut HashSet<String>, category: &str) {
    let category = category.trim();
    if !category.is_empty() {
        categories.insert(category.to_owned());
    }
}

/// The mode actually in force for a client, resolving `auto` (`:auto` resolves
/// to `category_only` when the client reports categories and has any
/// configured, else `adopt`).
#[must_use]
pub fn effective_mode(config: &ClientConfig) -> EffectiveMode {
    match config.external_torrents.as_str() {
        "adopt" => EffectiveMode::Adopt,
        "category_only" => EffectiveMode::CategoryOnly,
        "ignore" => EffectiveMode::Ignore,
        _ => {
            if supports_categories(config.client_type) && !configured_categories(config).is_empty()
            {
                EffectiveMode::CategoryOnly
            } else {
                EffectiveMode::Adopt
            }
        }
    }
}

/// Whether to adopt this torrent from this client, and why not when the answer
/// is no.
#[must_use]
pub fn decide(config: &ClientConfig, status: &DownloadStatus) -> Decision {
    match effective_mode(config) {
        EffectiveMode::Ignore => Decision::ExcludedByIgnore,
        EffectiveMode::Adopt => Decision::Adopt,
        EffectiveMode::CategoryOnly => {
            if category_match(config, status) {
                Decision::Adopt
            } else {
                Decision::ExcludedByCategory
            }
        }
    }
}

/// Whether to adopt this torrent from this client
/// (`ExternalPolicy.adopt?/2`).
#[must_use]
pub fn adopt(config: &ClientConfig, status: &DownloadStatus) -> bool {
    decide(config, status) == Decision::Adopt
}

fn category_match(config: &ClientConfig, status: &DownloadStatus) -> bool {
    let configured = configured_categories(config);
    status
        .categories
        .iter()
        .any(|category| configured.contains(category))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn client(
        external_torrents: &str,
        category: Option<&str>,
        categories: serde_json::Value,
    ) -> ClientConfig {
        ClientConfig {
            id: "c1".to_owned(),
            name: "qbit".to_owned(),
            client_type: ClientType::Qbittorrent,
            enabled: true,
            priority: 1,
            host: None,
            port: None,
            use_ssl: false,
            url_base: None,
            web_ui_url: None,
            username: None,
            password: None,
            api_key: None,
            category: category.map(str::to_owned),
            categories,
            priority_profile: json!({}),
            incomplete_grace_minutes: 60,
            download_directory: None,
            connection_settings: json!({}),
            remove_completed: false,
            external_torrents: external_torrents.to_owned(),
            updated_by_id: None,
            inserted_at: None,
            updated_at: None,
            runtime: false,
            built_in: None,
        }
    }

    fn status(categories: &[&str]) -> DownloadStatus {
        let mut status = DownloadStatus::new("id", "Torrent", crate::model::DownloadState::Seeding);
        status.categories = categories.iter().map(|c| (*c).to_owned()).collect();
        status
    }

    #[test]
    fn adopt_mode_adopts_everything() {
        let config = client("adopt", None, json!({}));
        assert_eq!(decide(&config, &status(&[])), Decision::Adopt);
        assert_eq!(decide(&config, &status(&["other"])), Decision::Adopt);
    }

    #[test]
    fn ignore_mode_excludes_everything() {
        let config = client("ignore", Some("mydia"), json!({}));
        assert_eq!(
            decide(&config, &status(&["mydia"])),
            Decision::ExcludedByIgnore
        );
    }

    #[test]
    fn category_only_keeps_only_configured_categories() {
        let config = client("category_only", Some("mydia"), json!({}));
        assert!(adopt(&config, &status(&["mydia"])));
        assert!(!adopt(&config, &status(&["manual"])));
        assert!(!adopt(&config, &status(&[])));
    }

    #[test]
    fn auto_scopes_to_the_category_when_one_is_configured() {
        let config = client("auto", None, json!({"movie": "mydia"}));
        assert!(adopt(&config, &status(&["mydia"])));
        assert!(!adopt(&config, &status(&["manual"])));
    }

    #[test]
    fn auto_adopts_everything_without_a_configured_category() {
        let config = client("auto", None, json!({}));
        assert!(adopt(&config, &status(&[])));
        assert!(adopt(&config, &status(&["manual"])));
    }
}

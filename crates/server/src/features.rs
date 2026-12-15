//! The slices this binary serves.

use std::sync::Arc;

use mydia_http::Feature;

/// All 18 slices, in a stable order.
pub fn features() -> Vec<Arc<dyn Feature>> {
    vec![
        Arc::new(mydia_accounts::AccountsFeature),
        Arc::new(mydia_settings::SettingsFeature),
        Arc::new(mydia_library::LibraryFeature),
        Arc::new(mydia_system::SystemFeature),
        Arc::new(mydia_streaming::StreamingFeature),
        Arc::new(mydia_subtitles::SubtitlesFeature),
        Arc::new(mydia_remote_access::RemoteAccessFeature),
        Arc::new(mydia_library_api::LibraryApiFeature),
        Arc::new(mydia_metadata::MetadataFeature),
        Arc::new(mydia_collections::CollectionsFeature),
        Arc::new(mydia_quality::QualityFeature),
        Arc::new(mydia_indexers::IndexersFeature),
        Arc::new(mydia_downloads::DownloadsFeature),
        Arc::new(mydia_import_lists::ImportListsFeature),
        Arc::new(mydia_requests::RequestsFeature),
        Arc::new(mydia_vpn::VpnFeature),
        Arc::new(mydia_plugins::PluginsFeature),
        Arc::new(mydia_media_servers::MediaServersFeature),
    ]
}

#[cfg(test)]
mod tests {
    use super::features;

    #[test]
    fn lists_all_eighteen_slices_once() {
        let mut names: Vec<_> = features().iter().map(|f| f.name()).collect();
        assert_eq!(names.len(), 18);
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 18);
    }
}

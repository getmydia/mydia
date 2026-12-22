//! `Mydia.Downloads.ClientAdoption`: decides whether a download whose client
//! is gone can be re-adopted by a client that is still configured, and which
//! orphan failure state an adoption may clear.

use crate::model::ClientType;

/// The client types whose `download_client_id` is a portable, content-addressed
/// identifier (`ClientAdoption.adoptable_types/0`).
pub const ADOPTABLE_TYPES: [ClientType; 4] = [
    ClientType::Qbittorrent,
    ClientType::Transmission,
    ClientType::Rqbit,
    ClientType::Rtorrent,
];

/// The copy the previously released code wrote for every client-gone case,
/// before `import_failure_reason: "no_client"` existed to tell them apart.
pub const LEGACY_ORPHAN_MESSAGE_PREFIX: &str = "Removed from download client";

#[must_use]
pub fn adoptable(client_type: ClientType) -> bool {
    ADOPTABLE_TYPES.contains(&client_type)
}

/// `ClientAdoption.orphan_state?/2`: whether a download's persisted failure
/// state is orphan state this feature owns, and may therefore clear when a
/// client picks the download back up.
#[must_use]
pub fn orphan_state(import_failure_reason: Option<&str>, error_message: Option<&str>) -> bool {
    match import_failure_reason {
        Some("no_client") => true,
        None => {
            error_message.is_some_and(|message| message.starts_with(LEGACY_ORPHAN_MESSAGE_PREFIX))
        }
        Some(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orphan_state_matches_the_no_client_tag_and_legacy_prefix_only() {
        assert!(orphan_state(Some("no_client"), None));
        assert!(orphan_state(Some("no_client"), Some("anything")));
        assert!(orphan_state(
            None,
            Some("Removed from download client 'qbit' before import completed.")
        ));
        assert!(!orphan_state(
            None,
            Some(
                "Download client 'qbit' is disabled in Mydia, so its downloads are no longer tracked."
            )
        ));
        assert!(!orphan_state(
            Some("no_importable_files"),
            Some("Removed from download client 'qbit' before import completed.")
        ));
        assert!(!orphan_state(Some("path_mapping_mismatch"), None));
        assert!(!orphan_state(None, None));
    }

    #[test]
    fn adoptable_types_exclude_non_torrent_clients() {
        for client_type in [
            ClientType::Qbittorrent,
            ClientType::Transmission,
            ClientType::Rqbit,
            ClientType::Rtorrent,
        ] {
            assert!(adoptable(client_type));
        }
        for client_type in [
            ClientType::Sabnzbd,
            ClientType::Nzbget,
            ClientType::Debrid,
            ClientType::Blackhole,
        ] {
            assert!(!adoptable(client_type));
        }
    }
}

//! Media tool provisioning: the pinned build manifest, archive verification
//! and extraction, and the [`ToolsProvisioner`] service.

pub mod archive;
pub mod manifest;
pub mod provisioner;

pub use archive::{ToolError, extract_tools, verify_sha256};
pub use manifest::{ArchiveKind, PinnedArtifact, artifacts_for_current_platform};
pub use provisioner::{
    ToolStatus, ToolsProvisioner, ToolsStatus, apply_lookup, boot_provision, lookup_from_config,
};

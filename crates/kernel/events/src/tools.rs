//! Media-tool availability events that slices other than their publisher
//! react to. They live in the kernel so a slice below `system` in the
//! dependency graph (streaming) can subscribe without depending on it.

use serde::Serialize;

use crate::{Audience, Event};

/// The resolved media tools changed: a provisioning run installed tools or
/// the configuration was reloaded and the tool lookup reapplied (published
/// by `system`). Streaming re-runs its hardware and tonemap probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MediaToolsChanged;

impl Event for MediaToolsChanged {
    const TOPIC: &'static str = "system.media_tools_changed";

    fn audience(&self) -> Audience {
        Audience::Nobody
    }
}

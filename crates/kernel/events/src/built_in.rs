//! Built-in torrent client status changes that slices other than `downloads`
//! react to. In the kernel so `system` can subscribe without depending on
//! `downloads`.

use serde::Serialize;

use crate::{Audience, Event};

/// The built-in torrent client's status changed (published by `downloads`):
/// the health-alert watcher re-gathers on it, and the clients and downloads
/// pages refetch, as Elixir's do on `{:built_in_status, _}`. It carries
/// nothing, so every signed-in user may hear it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BuiltInStatusChanged;

impl Event for BuiltInStatusChanged {
    const TOPIC: &'static str = "downloads.built_in_status";

    fn audience(&self) -> Audience {
        Audience::Everyone
    }
}

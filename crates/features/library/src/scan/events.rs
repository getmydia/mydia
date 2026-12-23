//! The scanner's `library_scanner` `PubSub` broadcasts as typed events, for
//! admins (Elixir's library path admin page listens to them).

use mydia_core::auth::Role;
use mydia_events::{Audience, Event};
use serde::Serialize;

/// `{:library_scan_started, %{library_path_id, type}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScanStarted {
    pub library_path_id: String,
    pub r#type: String,
}

impl Event for ScanStarted {
    const TOPIC: &'static str = "library.scan_started";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

/// `{:library_scan_completed, %{...counts}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScanCompleted {
    pub library_path_id: String,
    pub r#type: String,
    pub new_files: usize,
    pub modified_files: usize,
    pub deleted_files: usize,
    pub auto_linked: usize,
}

impl Event for ScanCompleted {
    const TOPIC: &'static str = "library.scan_completed";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

/// `{:library_scan_failed, %{library_path_id, type, error}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScanFailed {
    pub library_path_id: String,
    pub r#type: String,
    pub error: String,
}

impl Event for ScanFailed {
    const TOPIC: &'static str = "library.scan_failed";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

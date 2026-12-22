//! Events this slice publishes on the kernel bus.

use mydia_core::auth::Role;
use mydia_events::{Audience, Event};
use serde::Serialize;
use uuid::Uuid;

use crate::logs::LogRecord;

/// A user's plugin shelf changed (`{:shelf_updated, shelf_id}` on Elixir's
/// `plugin_shelves:<user_id>` PubSub topic): a fill committed, a rating was
/// undone, or an access restriction change reset it. Seen by that user and
/// admins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShelfUpdated {
    pub user_id: Uuid,
    pub shelf_id: Uuid,
}

impl Event for ShelfUpdated {
    const TOPIC: &'static str = "plugins.shelf_updated";

    fn audience(&self) -> Audience {
        Audience::UserOrMinRole(self.user_id, Role::Admin)
    }
}

/// A plugin wrote an activity-log line (`{:plugin_log, log}` on Elixir's
/// `plugin_logs:<slug>` topic). The logs modal tails it; admins only.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LogAdded {
    pub log: LogRecord,
}

impl Event for LogAdded {
    const TOPIC: &'static str = "plugins.log_added";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

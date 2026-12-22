//! Access-change events that slices other than their publisher react to.
//! They live in the kernel so a slice below `accounts` in the dependency
//! graph (streaming) can subscribe without depending on it.

use mydia_core::auth::Role;
use serde::Serialize;
use uuid::Uuid;

use crate::{Audience, Event};

/// A user's restrictions were set or cleared (published by `accounts`).
/// Seen by that user and admins; streaming ends that user's HLS sessions
/// on files the new scope hides (`Accounts.revoke_stale_access/1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestrictionsChanged {
    pub user_id: Uuid,
}

impl Event for RestrictionsChanged {
    const TOPIC: &'static str = "accounts.restrictions_changed";

    fn audience(&self) -> Audience {
        Audience::UserOrMinRole(self.user_id, Role::Admin)
    }
}

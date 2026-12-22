//! VPN status-change events that slices other than `vpn` react to. They live
//! in the kernel so `system` can subscribe without depending on `vpn`.

use mydia_core::auth::Role;
use serde::Serialize;

use crate::{Audience, Event};

/// The built-in VPN's status changed (published by `vpn`). The health-alert
/// watcher re-gathers on it, as `Mydia.Health.Alerts` does on
/// `{:vpn_status, _}`. Admins only, for the settings page's VPN and proxy rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct VpnStatusChanged;

impl Event for VpnStatusChanged {
    const TOPIC: &'static str = "vpn.status_changed";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

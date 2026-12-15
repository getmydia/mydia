//! The `vpn` feature slice. See `AGENTS.md` for what it owns.

use mydia_http::Feature;

/// The `vpn` slice, mounted at `/api/v1/vpn`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct VpnFeature;

impl Feature for VpnFeature {
    fn name(&self) -> &'static str {
        "vpn"
    }
}

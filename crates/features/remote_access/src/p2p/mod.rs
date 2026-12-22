//! What a paired player asks over p2p (`Mydia.P2p.Server`'s request
//! handlers): pairing, GraphQL through the server's schema, and HLS, direct
//! play, download and artwork byte streams. [`RequestHandler`] answers each
//! request with a [`P2pReply`], which the host writes to the peer.

pub mod graphql;
pub mod handler;
pub mod hls;

pub use handler::{HlsBody, HlsReply, P2pReply, RequestHandler, UNSUPPORTED_REQUEST};

use mydia_core::auth::Principal;
use mydia_http::AppState;
use mydia_http::auth::{Authenticator, Credentials};

/// The principal an access token names (`Guardian.verify_token_with_claims`
/// on the access token); `None` for a token that is invalid, expired or
/// could not be checked. A paired device's token marks the device seen
/// (`touch_device_from_claims/1`).
pub(crate) async fn principal(state: &AppState, token: Option<&str>) -> Option<Principal> {
    let token = token.filter(|t| !t.is_empty())?;
    let authenticator = state.services.get::<dyn Authenticator>()?;
    let credentials = Credentials {
        session: None,
        bearer: Some(token.to_owned()),
        api_key: None,
        ip: std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
    };
    let principal = match authenticator.authenticate(&credentials).await {
        Ok(principal) => principal?,
        Err(failure) => {
            tracing::debug!("P2P: invalid auth token ({failure:?})");
            return None;
        }
    };
    if let (Some(device_id), Some(devices)) = (
        principal.device_id,
        state
            .services
            .get::<dyn mydia_accounts::hooks::DeviceDirectory>(),
    ) {
        devices.touch(device_id).await;
    }
    Some(principal)
}

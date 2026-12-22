//! `dashboard_basic_auth/2`: `Plug.BasicAuth.basic_auth/2` (Plug 1.20.4)
//! with the realm `Metadata Relay Dashboard` and the configured
//! `DASHBOARD_USERNAME` / `DASHBOARD_PASSWORD`.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{AUTHORIZATION, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use base64::Engine as _;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use subtle::ConstantTimeEq as _;

use crate::AppState;

pub const REALM: &str = "Metadata Relay Dashboard";

/// `Base.decode64/1`: padding required, non-zero trailing bits accepted.
const DECODE64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::RequireCanonical),
);

/// The layer: the request goes on with valid credentials, otherwise
/// [`unauthorized`].
pub async fn basic_auth(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let config = &state.config;
    if authorized(
        req.headers(),
        &config.dashboard_username,
        &config.dashboard_password,
    ) {
        next.run(req).await
    } else {
        unauthorized()
    }
}

/// Whether the request carries the credentials: both halves are compared
/// in constant time (for equal lengths, as `Plug.Crypto.secure_compare/2`),
/// and both comparisons always run.
pub fn authorized(headers: &HeaderMap, username: &str, password: &str) -> bool {
    let Some((user, pass)) = parse_basic_auth(headers) else {
        return false;
    };
    let valid_username = secure_compare(username.as_bytes(), &user);
    let valid_password = secure_compare(password.as_bytes(), &pass);
    valid_username & valid_password
}

/// `Plug.Crypto.secure_compare/2`.
pub fn secure_compare(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len() && bool::from(left.ct_eq(right))
}

/// `Plug.BasicAuth.parse_basic_auth/1`: exactly one `authorization` header,
/// `Basic ` (case-sensitive) then base64 of `user:pass`, split at the first
/// colon. Either half may be empty.
pub fn parse_basic_auth(headers: &HeaderMap) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut values = headers.get_all(AUTHORIZATION).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return None;
    };
    let encoded = value.as_bytes().strip_prefix(b"Basic ")?;
    let decoded = DECODE64.decode(encoded).ok()?;
    let colon = decoded.iter().position(|&b| b == b':')?;
    Some((decoded[..colon].to_vec(), decoded[colon + 1..].to_vec()))
}

/// `Plug.BasicAuth.encode_basic_auth/2`.
pub fn encode_basic_auth(user: &str, pass: &str) -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"))
    )
}

/// `request_basic_auth/2`: 401, body `Unauthorized`, no content type, and
/// `www-authenticate: Basic realm="Metadata Relay Dashboard"` (quotes
/// stripped from the realm).
pub fn unauthorized() -> Response {
    let mut resp = Response::new(Body::from("Unauthorized"));
    *resp.status_mut() = StatusCode::UNAUTHORIZED;
    let challenge = format!("Basic realm=\"{}\"", REALM.replace('"', ""));
    if let Ok(value) = HeaderValue::from_str(&challenge) {
        resp.headers_mut().insert(WWW_AUTHENTICATE, value);
    }
    resp
}

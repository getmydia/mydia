//! Kernel primitives shared by every crate: the authenticated principal,
//! time, error classification, the metrics histogram and Phoenix.Token-compatible signing.

pub mod auth;
pub mod clock;
pub mod error;
pub mod error_report;
pub mod metrics;
pub mod paths;
pub mod plug_crypto;
#[cfg(feature = "test-support")]
pub mod test_support;
pub mod time_zone;

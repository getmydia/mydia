//! Kernel primitives shared by every crate: the authenticated principal,
//! time and error classification.

pub mod auth;
pub mod clock;
pub mod error;
pub mod time_zone;

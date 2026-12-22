//! Entities for the tables this slice owns, generated from the baseline schema.
#![allow(
    clippy::struct_excessive_bools,
    reason = "generated: one field per column"
)]

pub mod api_keys;
pub mod calendar_feed_tokens;
pub mod custom_themes;
pub mod user_access_restrictions;
pub mod user_passkeys;
pub mod user_preferences;
pub mod user_recovery_codes;
pub mod users;

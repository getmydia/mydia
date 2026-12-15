//! Credential primitives that read and write the same formats as Elixir mydia,
//! so existing password hashes, Guardian JWTs and API keys keep working.
//!
//! Hashing parameters drop to Elixir's test values (bcrypt cost 4, Argon2
//! m=256 KiB t=1) under `cfg(test)` and the `fast-hash` feature. Verification
//! always reads the parameters from the stored hash.

pub mod api_key;
pub mod jwt;
pub mod limiter;
pub mod password;
pub mod totp;

//! Credential primitives that read and write the same formats as Elixir mydia,
//! so existing password hashes, Guardian JWTs and API keys keep working.
//!
//! Hashing parameters drop to Elixir's test values (bcrypt cost 4, Argon2
//! m=256 KiB t=1) under `cfg(test)` and the `fast-hash` feature. Verification
//! always reads the parameters from the stored hash.

// Cheap hashing must never reach a release build. `fast-hash` is meant only
// for this crate's own tests; a release build that selects test targets
// (`cargo build --release --all-targets`) would otherwise ship it.
#[cfg(all(feature = "fast-hash", not(debug_assertions)))]
compile_error!(
    "the `fast-hash` feature of mydia-accounts is for debug test builds only; \
     it must not be enabled in a release build"
);

pub mod api_key;
pub mod jwt;
pub mod limiter;
pub mod password;
pub mod totp;

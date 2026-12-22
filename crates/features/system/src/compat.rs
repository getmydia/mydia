//! `serverCompatibility`: this server's version and the player versions it
//! works with (`lib/mydia/system.ex`).

/// `BUILD_VERSION` (`0.0.0-dev` when unset) and `BUILD_COMMIT` from the
/// kernel: `server_version` is the display form (`<version>*<sha7>`),
/// `build_version` the bare version.
pub use mydia_http::{build_version, server_version};

/// The bare build version (`0.0.0-dev` when unset): what the update check
/// sends and compares, never the `*<sha>` display form.
pub fn release_version() -> &'static str {
    build_version()
}

/// Oldest player version this server works with.
pub const MIN_PLAYER_VERSION: &str = "0.9.0";
/// Oldest player version this server would rather you ran.
pub const RECOMMENDED_PLAYER_VERSION: &str = "0.9.0";

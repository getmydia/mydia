//! `serverCompatibility`: this server's version and the player versions it
//! works with (`lib/mydia/system.ex`).

/// `System.app_version/0`: `BUILD_VERSION` (`0.0.0-dev` when unset) plus
/// `*<first 7 of BUILD_COMMIT>` when that is set. Shared with the kernel
/// `/api/v1/health` probe through `mydia_http::server_version`.
pub use mydia_http::server_version;

/// Oldest player version this server works with.
pub const MIN_PLAYER_VERSION: &str = "0.9.0";
/// Oldest player version this server would rather you ran.
pub const RECOMMENDED_PLAYER_VERSION: &str = "0.9.0";

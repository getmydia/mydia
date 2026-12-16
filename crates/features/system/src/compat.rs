//! `serverCompatibility`: this server's version and the player versions it
//! works with (`lib/mydia/system.ex`).

/// `BUILD_VERSION` at compile time.
const BUILD_VERSION: Option<&str> = option_env!("BUILD_VERSION");
/// `BUILD_COMMIT` at compile time.
const BUILD_COMMIT: Option<&str> = option_env!("BUILD_COMMIT");

/// Oldest player version this server works with.
pub const MIN_PLAYER_VERSION: &str = "0.9.0";
/// Oldest player version this server would rather you ran.
pub const RECOMMENDED_PLAYER_VERSION: &str = "0.9.0";

/// The version this binary was built as: `BUILD_VERSION` (`0.0.0-dev`
/// when unset; never the crate version, which the player would read as a
/// real release), plus `*<first 7 of BUILD_COMMIT>` when that is set.
pub fn server_version() -> String {
    version_with(BUILD_VERSION, BUILD_COMMIT)
}

/// [`server_version`] for explicit build values.
fn version_with(version: Option<&str>, commit: Option<&str>) -> String {
    let base = version.filter(|v| !v.is_empty()).unwrap_or("0.0.0-dev");
    match commit.filter(|c| !c.is_empty()) {
        Some(commit) => format!("{base}*{}", commit.chars().take(7).collect::<String>()),
        None => base.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::version_with;

    #[test]
    fn version_defaults_and_commit_suffix() {
        assert_eq!(version_with(None, None), "0.0.0-dev");
        assert_eq!(version_with(Some(""), Some("")), "0.0.0-dev");
        assert_eq!(version_with(Some("0.16.0"), None), "0.16.0");
        assert_eq!(
            version_with(Some("0.16.0"), Some("0123456789abcdef")),
            "0.16.0*0123456"
        );
        assert_eq!(version_with(None, Some("abc")), "0.0.0-dev*abc");
    }
}

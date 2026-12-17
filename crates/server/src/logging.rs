use std::collections::HashMap;
use std::hash::BuildHasher;

/// The tracing filter a portable process starts with.
///
/// `RUST_LOG` keeps its usual precedence when set. Otherwise `LOG_LEVEL`
/// follows the Elixir process (debug, info, warning, error; unknown values
/// use info).
pub fn log_filter_for<S: BuildHasher>(env: &HashMap<String, String, S>) -> String {
    if let Some(raw) = env
        .get("RUST_LOG")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
    {
        return raw.to_owned();
    }
    match env.get("LOG_LEVEL").map(|value| value.trim()) {
        Some("debug") => "debug",
        Some("error") => "error",
        Some("warning" | "warn") => "warn",
        _ => "info",
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(level: Option<&str>, rust_log: Option<&str>) -> HashMap<String, String> {
        let mut env = HashMap::new();
        if let Some(level) = level {
            env.insert("LOG_LEVEL".to_owned(), level.to_owned());
        }
        if let Some(rust_log) = rust_log {
            env.insert("RUST_LOG".to_owned(), rust_log.to_owned());
        }
        env
    }

    #[test]
    fn log_filter_follows_log_level_and_rust_log() {
        assert_eq!(log_filter_for(&env(None, None)), "info");
        assert_eq!(log_filter_for(&env(Some("debug"), None)), "debug");
        assert_eq!(log_filter_for(&env(Some("warning"), None)), "warn");
        assert_eq!(log_filter_for(&env(Some("warn"), None)), "warn");
        assert_eq!(log_filter_for(&env(Some("blue"), None)), "info");
        assert_eq!(
            log_filter_for(&env(Some("error"), Some("mydia=trace"))),
            "mydia=trace"
        );
    }
}

use std::collections::HashMap;
use std::hash::BuildHasher;

/// The tracing filter a portable process starts with.
///
/// `RUST_LOG` keeps its usual precedence when set. Otherwise `LOG_LEVEL` follows
/// the Elixir process (debug, info, warning, error; unknown values use info).
/// Without it, the deprecated `MYDIA_DEBUG=true` turns on debug logging
/// (Elixir's `config/dev.exs`, where it beat `LOG_LEVEL`).
pub fn log_filter_for<S: BuildHasher>(env: &HashMap<String, String, S>) -> String {
    if let Some(raw) = env
        .get("RUST_LOG")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
    {
        return raw.to_owned();
    }
    if debug_mode(env) {
        return "debug".to_owned();
    }
    match env.get("LOG_LEVEL").map(|value| value.trim()) {
        Some("debug") => "debug",
        Some("error") => "error",
        Some("warning" | "warn") => "warn",
        _ => "info",
    }
    .to_owned()
}

/// Whether debug logging is on: `LOG_LEVEL=debug`, or `MYDIA_DEBUG=true`
/// without a `LOG_LEVEL` (`Mydia.Logger.debug_mode?/0`).
pub fn debug_mode<S: BuildHasher>(env: &HashMap<String, String, S>) -> bool {
    match env.get("LOG_LEVEL").map(|value| value.trim()) {
        None | Some("") => env.get("MYDIA_DEBUG").map(String::as_str) == Some("true"),
        level => level == Some("debug"),
    }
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

    fn debug_env(value: Option<&str>) -> HashMap<String, String> {
        let mut env = HashMap::new();
        if let Some(value) = value {
            env.insert("MYDIA_DEBUG".to_owned(), value.to_owned());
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

    #[test]
    fn mydia_debug_turns_on_debug_logging() {
        assert_eq!(log_filter_for(&debug_env(Some("true"))), "debug");
        // Only the exact string "true", as in Elixir.
        for other in ["1", "TRUE", "yes", "false", ""] {
            assert_eq!(log_filter_for(&debug_env(Some(other))), "info", "{other}");
        }
        // The current name wins, unless it is blank; RUST_LOG beats both.
        let mut map = env(Some("warning"), None);
        map.insert("MYDIA_DEBUG".to_owned(), "true".to_owned());
        assert_eq!(log_filter_for(&map), "warn");
        map.insert("LOG_LEVEL".to_owned(), " ".to_owned());
        assert_eq!(log_filter_for(&map), "debug");
        let mut with_rust_log = map.clone();
        with_rust_log.insert("RUST_LOG".to_owned(), "mydia=info".to_owned());
        assert_eq!(log_filter_for(&with_rust_log), "mydia=info");
        assert!(debug_mode(&debug_env(Some("true"))));
        assert!(debug_mode(&env(Some("debug"), None)));
        assert!(!debug_mode(&env(None, None)));
    }
}

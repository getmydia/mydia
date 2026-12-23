//! `Mydia.CrashReporter.Sanitizer`: removes secrets from a report before it
//! leaves the server.
//!
//! Usernames in paths are replaced, URLs with credentials are redacted, and
//! API keys, bearer/JWT tokens, passwords and sensitive metadata keys become
//! `[REDACTED]`; file paths, IP addresses and other debugging context stay.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::CrashReport;

#[expect(clippy::expect_used, reason = "static regex literals cannot fail")]
fn compile(pattern: &'static str) -> Regex {
    Regex::new(pattern).expect("static crash sanitizer pattern")
}

static HOME_PATH: LazyLock<Regex> = LazyLock::new(|| compile(r"/home/[^/\s]+"));
static USERS_PATH: LazyLock<Regex> = LazyLock::new(|| compile(r"/Users/[^/\s]+"));
static WINDOWS_USERS_PATH: LazyLock<Regex> = LazyLock::new(|| compile(r"C:\\Users\\[^\\:\s]+"));
static HTTP_CREDENTIALS: LazyLock<Regex> = LazyLock::new(|| compile(r"https?://[^:]+:[^@]+@"));
static POSTGRES_CREDENTIALS: LazyLock<Regex> =
    LazyLock::new(|| compile(r"postgres://[^:]+:[^@]+@"));
static MYSQL_CREDENTIALS: LazyLock<Regex> = LazyLock::new(|| compile(r"mysql://[^:]+:[^@]+@"));
static BEARER_TOKEN: LazyLock<Regex> = LazyLock::new(|| compile(r"Bearer\s+[a-zA-Z0-9_\-\.]+"));
static JWT_TOKEN: LazyLock<Regex> = LazyLock::new(|| compile(r"eyJ[\w-]+\.[\w-]+\.[\w-]+"));
static API_KEY: LazyLock<Regex> = LazyLock::new(|| compile(r"[a-zA-Z0-9_-]{32,}"));
static PASSWORD: LazyLock<Regex> = LazyLock::new(|| compile(r#"(?i)password["\s:=]+[^\s"]+"#));
static SECRET: LazyLock<Regex> = LazyLock::new(|| compile(r#"(?i)secret["\s:=]+[^\s"]+"#));
static API_KEY_FIELD: LazyLock<Regex> = LazyLock::new(|| compile(r#"(?i)api_key["\s:=]+[^\s"]+"#));

/// `Sanitizer.sanitize/1`: returns a report safe to send to the relay.
pub fn sanitize(mut report: CrashReport) -> CrashReport {
    report.error_message = sanitize_string(&report.error_message);
    for entry in &mut report.stacktrace {
        if let Some(file) = &entry.file {
            entry.file = Some(sanitize_file_path(file));
        }
    }
    report.metadata = sanitize_map(&report.metadata);
    report
}

/// `Sanitizer.sanitize_string/1`: the secret redactions applied to free text.
pub fn sanitize_string(input: &str) -> String {
    let text = redact_usernames_in_paths(input);
    let text = redact_urls(&text);
    let text = redact_tokens(&text);
    let text = redact_api_keys(&text);
    redact_credentials(&text)
}

/// `Sanitizer.sanitize_file_path/1`: paths keep their shape, only user names
/// are replaced.
pub fn sanitize_file_path(path: &str) -> String {
    redact_usernames_in_paths(path)
}

/// `Sanitizer.sensitive_key?/1`: whether a map or header key looks secret.
pub fn sensitive_key(key: &str) -> bool {
    let lower = key.to_lowercase();
    [
        "password",
        "secret",
        "api_key",
        "apikey",
        "token",
        "auth",
        "bearer",
        "credentials",
        "private_key",
        "private",
        "key",
        "jwt",
        "session",
        "cookie",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn redact_usernames_in_paths(input: &str) -> String {
    let text = HOME_PATH.replace_all(input, "/home/[USER]");
    let text = USERS_PATH.replace_all(&text, "/Users/[USER]");
    WINDOWS_USERS_PATH
        .replace_all(&text, r"C:\Users\[USER]")
        .into_owned()
}

fn redact_urls(input: &str) -> String {
    let text = HTTP_CREDENTIALS.replace_all(input, "https://[REDACTED]:[REDACTED]@");
    let text = POSTGRES_CREDENTIALS.replace_all(&text, "postgres://[REDACTED]:[REDACTED]@");
    MYSQL_CREDENTIALS
        .replace_all(&text, "mysql://[REDACTED]:[REDACTED]@")
        .into_owned()
}

fn redact_tokens(input: &str) -> String {
    let text = BEARER_TOKEN.replace_all(input, "Bearer [REDACTED]");
    JWT_TOKEN.replace_all(&text, "[REDACTED]").into_owned()
}

fn redact_api_keys(input: &str) -> String {
    API_KEY.replace_all(input, "[REDACTED]").into_owned()
}

fn redact_credentials(input: &str) -> String {
    let text = PASSWORD.replace_all(input, "password: [REDACTED]");
    let text = SECRET.replace_all(&text, "secret: [REDACTED]");
    API_KEY_FIELD
        .replace_all(&text, "api_key: [REDACTED]")
        .into_owned()
}

fn sanitize_map(map: &Map<String, Value>) -> Map<String, Value> {
    map.iter()
        .map(|(key, value)| (key.clone(), sanitize_value(key, value)))
        .collect()
}

fn sanitize_value(key: &str, value: &Value) -> Value {
    if sensitive_key(key) && value.is_string() {
        return Value::String("[REDACTED]".to_owned());
    }
    match value {
        Value::String(text) => Value::String(sanitize_string(text)),
        Value::Object(map) => Value::Object(sanitize_map(map)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| match item {
                    Value::Object(map) => Value::Object(sanitize_map(map)),
                    Value::String(text) => Value::String(sanitize_string(text)),
                    other => other.clone(),
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;
    use serde_json::json;

    fn message(text: &str) -> CrashReport {
        CrashReport {
            error_message: text.to_owned(),
            ..CrashReport::default()
        }
    }

    #[test]
    fn sanitizes_usernames_in_unix_and_windows_paths() {
        assert_eq!(
            sanitize(message("File not found: /home/user/mydia/data/file.txt")).error_message,
            "File not found: /home/[USER]/mydia/data/file.txt"
        );
        assert_eq!(
            sanitize(message("Missing /Users/alice/mydia/file.txt")).error_message,
            "Missing /Users/[USER]/mydia/file.txt"
        );
        assert_eq!(
            sanitize(message(r"Access denied: C:\Users\john\Documents\file.txt")).error_message,
            r"Access denied: C:\Users\[USER]\Documents\file.txt"
        );
        assert_eq!(
            sanitize(message("Error in /app/lib/mydia/app.ex:42")).error_message,
            "Error in /app/lib/mydia/app.ex:42"
        );
    }

    #[test]
    fn sanitizes_stacktrace_files_and_keeps_lines() {
        let report = CrashReport {
            stacktrace: vec![
                super::super::StackEntry {
                    module: "Mydia.App".to_owned(),
                    function: "run/1".to_owned(),
                    file: Some("/home/user/mydia/lib/mydia/app.ex".to_owned()),
                    line: Some(42),
                },
                super::super::StackEntry {
                    module: "Mydia.Web".to_owned(),
                    function: "call/2".to_owned(),
                    file: Some("/app/lib/mydia/web/router.ex".to_owned()),
                    line: Some(15),
                },
            ],
            ..CrashReport::default()
        };
        let sanitized = sanitize(report);
        assert_eq!(
            sanitized.stacktrace[0].file.as_deref(),
            Some("/home/[USER]/mydia/lib/mydia/app.ex")
        );
        assert_eq!(sanitized.stacktrace[0].line, Some(42));
        assert_eq!(
            sanitized.stacktrace[1].file.as_deref(),
            Some("/app/lib/mydia/web/router.ex")
        );
        assert_eq!(sanitized.stacktrace[1].line, Some(15));
    }

    #[test]
    fn redacts_api_keys_bearer_tokens_jwts_and_credentials() {
        assert_eq!(
            sanitize(message(
                "API key abc123def456ghi789jkl012mno345pqr is invalid"
            ))
            .error_message,
            "API key [REDACTED] is invalid"
        );
        assert_eq!(
            sanitize(message(
                "Authentication failed with Bearer abc123def456ghi789"
            ))
            .error_message,
            "Authentication failed with Bearer [REDACTED]"
        );
        assert_eq!(
            sanitize(message(
                "Invalid token: eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U"
            ))
            .error_message,
            "Invalid token: [REDACTED]"
        );
        assert_eq!(
            sanitize(message("Database connection failed: password: secret123")).error_message,
            "Database connection failed: password: [REDACTED]"
        );
        assert_eq!(
            sanitize(message("api_key=abcdef")).error_message,
            "api_key: [REDACTED]"
        );
    }

    #[test]
    fn redacts_credentials_in_urls_and_keeps_ips() {
        assert_eq!(
            sanitize(message(
                "Failed to connect to https://user:pass123@example.com/api"
            ))
            .error_message,
            "Failed to connect to https://[REDACTED]:[REDACTED]@example.com/api"
        );
        assert_eq!(
            sanitize(message(
                "Connection failed: postgres://user:password@localhost/db"
            ))
            .error_message,
            "Connection failed: postgres://[REDACTED]:[REDACTED]@localhost/db"
        );
        assert_eq!(
            sanitize(message("Connection from 192.168.1.100 denied")).error_message,
            "Connection from 192.168.1.100 denied"
        );
    }

    #[test]
    fn sanitizes_metadata_maps_lists_and_sensitive_keys() {
        let report = CrashReport {
            metadata: json!({
                "api_key": "secret123",
                "password": "pass456",
                "secret_token": "token789",
                "normal_value": "ok",
                "user": {
                    "name": "John",
                    "email": "john@example.com",
                    "api_key": "secret123"
                },
                "credentials": [
                    {"username": "user1", "password": "pass1"},
                    {"username": "user2", "password": "pass2"}
                ]
            })
            .as_object()
            .unwrap()
            .clone(),
            ..CrashReport::default()
        };
        let sanitized = sanitize(report);
        assert_eq!(sanitized.metadata["api_key"], json!("[REDACTED]"));
        assert_eq!(sanitized.metadata["password"], json!("[REDACTED]"));
        assert_eq!(sanitized.metadata["secret_token"], json!("[REDACTED]"));
        assert_eq!(sanitized.metadata["normal_value"], json!("ok"));
        assert_eq!(
            sanitized.metadata["user"],
            json!({"name": "John", "email": "john@example.com", "api_key": "[REDACTED]"})
        );
        assert_eq!(
            sanitized.metadata["credentials"],
            json!([
                {"username": "user1", "password": "[REDACTED]"},
                {"username": "user2", "password": "[REDACTED]"}
            ])
        );
    }

    #[test]
    fn handles_empty_values_and_comprehensive_reports() {
        let empty = sanitize(CrashReport::default());
        assert_eq!(empty, CrashReport::default());

        let report = CrashReport {
            error_message: "Database connection failed at /home/user/mydia/lib/mydia/repo.ex with postgres://admin:secret@192.168.1.10/mydb".to_owned(),
            stacktrace: vec![
                super::super::StackEntry {
                    module: "Mydia.Repo".to_owned(),
                    function: "connect/1".to_owned(),
                    file: Some("/home/user/mydia/lib/mydia/repo.ex".to_owned()),
                    line: Some(42),
                },
                super::super::StackEntry {
                    module: "Mydia.Application".to_owned(),
                    function: "start/2".to_owned(),
                    file: Some("/home/user/mydia/lib/mydia/application.ex".to_owned()),
                    line: Some(15),
                },
            ],
            metadata: json!({
                "database_url": "postgres://admin:secret@localhost/mydb",
                "api_key": "abcdef123456",
                "user_email": "admin@example.com",
                "server_ip": "192.168.1.10",
                "version": "1.0.0"
            })
            .as_object()
            .unwrap()
            .clone(),
            ..CrashReport::default()
        };
        let sanitized = sanitize(report);
        assert!(sanitized.error_message.contains(
            "/home/[USER]/mydia/lib/mydia/repo.ex with postgres://[REDACTED]:[REDACTED]@192.168.1.10/mydb"
        ));
        assert_eq!(
            sanitized.stacktrace[0].file.as_deref(),
            Some("/home/[USER]/mydia/lib/mydia/repo.ex")
        );
        assert_eq!(
            sanitized.stacktrace[1].file.as_deref(),
            Some("/home/[USER]/mydia/lib/mydia/application.ex")
        );
        assert!(
            sanitized.metadata["database_url"]
                .as_str()
                .unwrap()
                .contains("postgres://[REDACTED]:[REDACTED]@localhost/mydb")
        );
        assert_eq!(sanitized.metadata["api_key"], json!("[REDACTED]"));
        assert_eq!(sanitized.metadata["user_email"], json!("admin@example.com"));
        assert_eq!(sanitized.metadata["server_ip"], json!("192.168.1.10"));
        assert_eq!(sanitized.metadata["version"], json!("1.0.0"));
    }

    #[test]
    fn sensitive_keys_match_elixirs_substrings() {
        for key in [
            "password",
            "Password",
            "secret",
            "api_key",
            "apiKey",
            "token",
            "authorization",
            "bearer",
            "credentials",
            "private_key",
            "private",
            "key",
            "jwt",
            "session_id",
            "cookie",
        ] {
            assert!(sensitive_key(key), "{key}");
        }
        assert!(!sensitive_key("username"));
        assert!(!sensitive_key("normal_value"));
    }
}

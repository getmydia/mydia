//! The per-OS data root: the one directory the server keeps its runtime
//! state under, resolved from the environment map before any database exists.
//!
//! `MYDIA_DATA_DIR` wins when non-empty. Otherwise the default is
//! `$HOME/Library/Application Support/mydia` on macOS and
//! `%ProgramData%\mydia` on Windows; Linux (and any platform whose variable
//! is missing or empty) falls back to `priv/data`, the Elixir value Docker
//! images keep.

use std::collections::HashMap;
use std::ffi::OsString;
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};

/// The data root for `env`:
///
/// 1. `MYDIA_DATA_DIR`, when non-empty;
/// 2. macOS: `$HOME/Library/Application Support/mydia`;
/// 3. Windows: `%ProgramData%\mydia`;
/// 4. `priv/data` (Linux, and when a platform variable is missing or empty).
///
/// Windows environment lookups are case-insensitive; elsewhere only the exact
/// variable names are read.
pub fn data_root<S: BuildHasher>(env: &HashMap<String, String, S>) -> PathBuf {
    if let Some(dir) = var(env, "MYDIA_DATA_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    platform_data_root(env)
}

/// A generated-media base registered in `Services`, which slices use instead of
/// [`generated_media_base`] (tests point it at a temporary directory).
#[derive(Debug, Clone)]
pub struct GeneratedMediaBase(pub PathBuf);

/// The generated-media base (`GeneratedMedia.base_path/0`), holding covers,
/// sprites, hosted posters and avatars: `MYDIA_GENERATED_DIR` when non-empty
/// (installs without the container's `/data`, such as the NixOS module);
/// otherwise release builds use Elixir's production value, `/data/generated`,
/// and debug builds Elixir's development default, `priv/generated`.
pub fn generated_media_base() -> PathBuf {
    generated_media_base_from(std::env::var_os("MYDIA_GENERATED_DIR"))
}

fn generated_media_base_from(dir: Option<OsString>) -> PathBuf {
    if let Some(dir) = dir.filter(|dir| !dir.is_empty()) {
        PathBuf::from(dir)
    } else if cfg!(debug_assertions) {
        PathBuf::from("priv/generated")
    } else {
        PathBuf::from("/data/generated")
    }
}

/// Creates the data root directory and any missing parents.
///
/// SQLite opens with `create_if_missing(true)` but cannot create a missing
/// parent directory, and the per-OS default root is not created by the OS.
pub fn ensure_data_root(root: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(root)
}

/// The relative fallback (Elixir's value, kept by the Linux/Docker defaults).
fn default_data_root() -> PathBuf {
    PathBuf::from("priv/data")
}

#[cfg(target_os = "macos")]
fn platform_data_root<S: BuildHasher>(env: &HashMap<String, String, S>) -> PathBuf {
    var(env, "HOME")
        .filter(|v| !v.is_empty())
        .map_or_else(default_data_root, |home| {
            PathBuf::from(home).join("Library/Application Support/mydia")
        })
}

#[cfg(windows)]
fn platform_data_root<S: BuildHasher>(env: &HashMap<String, String, S>) -> PathBuf {
    var(env, "ProgramData")
        .filter(|v| !v.is_empty())
        .map_or_else(default_data_root, |dir| PathBuf::from(dir).join("mydia"))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn platform_data_root<S: BuildHasher>(_env: &HashMap<String, String, S>) -> PathBuf {
    default_data_root()
}

/// One environment variable, case-insensitively on Windows.
#[cfg(windows)]
fn var<'a, S: BuildHasher>(env: &'a HashMap<String, String, S>, name: &str) -> Option<&'a str> {
    env.iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

/// One environment variable, matching the exact name.
#[cfg(not(windows))]
fn var<'a, S: BuildHasher>(env: &'a HashMap<String, String, S>, name: &str) -> Option<&'a str> {
    env.get(name).map(String::as_str)
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use super::*;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn mydia_data_dir_wins() {
        let e = env(&[
            ("MYDIA_DATA_DIR", "/srv/mydia"),
            ("HOME", "/Users/me"),
            ("ProgramData", r"C:\ProgramData"),
        ]);
        assert_eq!(data_root(&e), PathBuf::from("/srv/mydia"));
    }

    #[test]
    fn ensure_data_root_creates_a_missing_nested_directory() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("missing/nested/mydia");
        assert!(!root.exists());
        ensure_data_root(&root).unwrap();
        assert!(root.is_dir());
        // An existing directory is left alone.
        ensure_data_root(&root).unwrap();
    }

    #[test]
    fn generated_media_base_follows_its_variable_when_set() {
        let default = generated_media_base_from(None);
        assert_eq!(
            generated_media_base_from(Some("/srv/generated".into())),
            PathBuf::from("/srv/generated")
        );
        assert_eq!(generated_media_base_from(Some("".into())), default);
    }

    #[test]
    fn empty_override_is_ignored() {
        let with_empty = env(&[
            ("MYDIA_DATA_DIR", ""),
            ("HOME", "/Users/me"),
            ("ProgramData", r"C:\ProgramData"),
        ]);
        let without = env(&[("HOME", "/Users/me"), ("ProgramData", r"C:\ProgramData")]);
        assert_eq!(data_root(&with_empty), data_root(&without));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_default_is_home_library_application_support() {
        assert_eq!(
            data_root(&env(&[("HOME", "/Users/me")])),
            PathBuf::from("/Users/me/Library/Application Support/mydia")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_default_is_program_data_case_insensitively() {
        let expected = PathBuf::from(r"C:\ProgramData").join("mydia");
        for key in ["ProgramData", "PROGRAMDATA", "programdata"] {
            assert_eq!(
                data_root(&env(&[(key, r"C:\ProgramData")])),
                expected,
                "{key}"
            );
        }
        // `MYDIA_DATA_DIR` is case-insensitive on Windows too.
        for key in ["MYDIA_DATA_DIR", "mydia_data_dir", "Mydia_Data_Dir"] {
            assert_eq!(
                data_root(&env(&[(key, r"D:\mydia")])),
                PathBuf::from(r"D:\mydia"),
                "{key}"
            );
        }
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn linux_default_is_priv_data() {
        assert_eq!(
            data_root(&env(&[("HOME", "/home/me")])),
            PathBuf::from("priv/data")
        );
        // Only the exact override name is read off Windows.
        assert_eq!(
            data_root(&env(&[("mydia_data_dir", "/srv/mydia")])),
            PathBuf::from("priv/data")
        );
    }

    /// A missing or empty platform variable falls back to `priv/data`.
    #[cfg(target_os = "macos")]
    #[test]
    fn missing_home_falls_back_to_priv_data() {
        assert_eq!(data_root(&env(&[])), PathBuf::from("priv/data"));
        assert_eq!(data_root(&env(&[("HOME", "")])), PathBuf::from("priv/data"));
    }

    #[cfg(windows)]
    #[test]
    fn missing_program_data_falls_back_to_priv_data() {
        assert_eq!(data_root(&env(&[])), PathBuf::from("priv/data"));
        assert_eq!(
            data_root(&env(&[("ProgramData", "")])),
            PathBuf::from("priv/data")
        );
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn empty_environment_falls_back_to_priv_data() {
        assert_eq!(data_root(&env(&[])), PathBuf::from("priv/data"));
        assert_eq!(data_root(&env(&[("HOME", "")])), PathBuf::from("priv/data"));
    }
}

//! Stored paths versus native paths.
//!
//! Every path stored in the database or passed between slices as a string
//! uses `/` as its separator, on every OS; native separators exist only at
//! the filesystem boundary. Convert a native path with [`to_stored`] when it
//! becomes a string, and a stored string with [`to_native`] when it reaches
//! `std::fs` / `tokio::fs`. On Unix both are the identity (a `\` in a Unix
//! file name is an ordinary character and stays as it is).

use std::path::{Path, PathBuf};

/// A native path as a stored string: `\` becomes `/` on Windows, and a
/// verbatim prefix is dropped (`\\?\D:\x` is `D:/x`, `\\?\UNC\nas\s` is
/// `//nas/s`).
#[cfg(windows)]
pub fn to_stored(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let raw = if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.into_owned()
    };
    let mut stored = raw.replace('\\', "/");
    // `d:/x` and `D:/x` are one directory: store the drive letter upper-case
    // so prefix checks on stored paths agree.
    if stored.as_bytes().get(1) == Some(&b':') && stored.as_bytes()[0].is_ascii_lowercase() {
        stored[..1].make_ascii_uppercase();
    }
    stored
}

/// A native path as a stored string (the identity on Unix).
#[cfg(not(windows))]
pub fn to_stored(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// A stored string as a native path: `/` becomes `\` on Windows.
#[cfg(windows)]
pub fn to_native(stored: &str) -> PathBuf {
    PathBuf::from(stored.replace('/', "\\"))
}

/// A stored string as a native path (the identity on Unix).
#[cfg(not(windows))]
pub fn to_native(stored: &str) -> PathBuf {
    PathBuf::from(stored)
}

/// Elixir's `Path.join(root, relative)` on stored strings: a leading
/// separator on `relative` is ignored. Callers handle `s3://` roots.
pub fn absolute(root: &str, relative: &str) -> String {
    #[cfg(windows)]
    let relative = relative.trim_start_matches(['/', '\\']);
    #[cfg(not(windows))]
    let relative = relative.trim_start_matches('/');
    to_stored(&to_native(root).join(relative))
}

/// Elixir's `Path.relative_to(path, root)` on stored strings: `path` with
/// the `root` prefix removed, or `path` itself when it is not under `root`.
#[cfg(not(windows))]
pub fn relative(path: &str, root: &str) -> String {
    Path::new(path)
        .strip_prefix(root)
        .map_or_else(|_| path.to_owned(), |p| p.to_string_lossy().into_owned())
}

/// Elixir's `Path.relative_to(path, root)` on stored strings. Either
/// separator is accepted, the drive letter compares case-insensitively and
/// a trailing separator on `root` is ignored; the result uses `/`.
#[cfg(windows)]
pub fn relative(path: &str, root: &str) -> String {
    let stored_path = to_stored(Path::new(path));
    let stored_root = to_stored(Path::new(root));
    let path_segments: Vec<&str> = stored_path.split('/').collect();
    let mut root_segments: Vec<&str> = stored_root.split('/').collect();
    while root_segments.len() > 1 && root_segments.last() == Some(&"") {
        root_segments.pop();
    }
    let under = path_segments.len() >= root_segments.len()
        && root_segments
            .iter()
            .zip(&path_segments)
            .enumerate()
            .all(|(i, (r, p))| {
                if i == 0 {
                    r.eq_ignore_ascii_case(p)
                } else {
                    r == p
                }
            });
    if under {
        path_segments[root_segments.len()..].join("/")
    } else {
        stored_path
    }
}

/// Splits an absolute stored path into its root (ending in `/`) and the
/// rest: `/` everywhere, and on Windows also a drive (`D:/`) or a share
/// (`//nas/share/`). `None` for a relative path.
pub fn split_root(stored: &str) -> Option<(&str, &str)> {
    #[cfg(windows)]
    {
        let bytes = stored.as_bytes();
        if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && &bytes[1..3] == b":/" {
            return Some(stored.split_at(3));
        }
        if let Some(rest) = stored.strip_prefix("//") {
            let mut parts = rest.splitn(3, '/');
            let server = parts.next().unwrap_or_default();
            let share = parts.next().unwrap_or_default();
            if server.is_empty() || share.is_empty() {
                return None;
            }
            let end = (2 + server.len() + 1 + share.len() + 1).min(stored.len());
            return Some(stored.split_at(end));
        }
    }
    stored.strip_prefix('/').map(|rest| ("/", rest))
}

/// Elixir's `Path.expand/1` on an absolute stored path: `.` and empty
/// segments dropped, `..` removed with its parent (never above the root).
/// `None` for a relative path.
pub fn expand(stored: &str) -> Option<String> {
    let (root, rest) = split_root(stored)?;
    let mut parts: Vec<&str> = Vec::new();
    for segment in rest.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    Some(format!("{root}{}", parts.join("/")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    #[test]
    fn absolute_ignores_leading_slash() {
        assert_eq!(absolute("/media/tv", "/Show/a.mkv"), "/media/tv/Show/a.mkv");
    }

    #[test]
    fn relative_strips_root_or_returns_path() {
        assert_eq!(relative("/media/tv/Show/a.mkv", "/media/tv/"), "Show/a.mkv");
        assert_eq!(relative("/other/a.mkv", "/media/tv"), "/other/a.mkv");
    }

    #[test]
    fn expand_resolves_dots_under_the_root() {
        assert_eq!(expand("/a/./b/../c/").as_deref(), Some("/a/c"));
        assert_eq!(expand("/../../etc").as_deref(), Some("/etc"));
        assert_eq!(expand("/").as_deref(), Some("/"));
        assert_eq!(expand("a/b"), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_roots_are_drives_and_shares() {
        assert_eq!(split_root("D:/x/y"), Some(("D:/", "x/y")));
        assert_eq!(split_root("//nas/media/tv"), Some(("//nas/media/", "tv")));
        assert_eq!(split_root("//nas/media"), Some(("//nas/media", "")));
        assert_eq!(expand("D:/Torrents/../x").as_deref(), Some("D:/x"));
        assert_eq!(expand("D:x"), None);
    }

    #[cfg(unix)]
    #[test]
    fn unix_backslash_is_kept() {
        assert_eq!(to_stored(Path::new("/m/a\\b.mkv")), "/m/a\\b.mkv");
        assert_eq!(to_native("/m/a\\b.mkv"), PathBuf::from("/m/a\\b.mkv"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_to_stored_upper_cases_the_drive_letter() {
        assert_eq!(to_stored(Path::new(r"d:\Media\a.mkv")), "D:/Media/a.mkv");
        assert_eq!(to_stored(Path::new(r"\\?\d:\Media")), "D:/Media");
    }

    #[cfg(windows)]
    #[test]
    fn windows_to_stored_uses_forward_slashes() {
        assert_eq!(
            to_stored(Path::new(r"D:\Media\TV\a.mkv")),
            "D:/Media/TV/a.mkv"
        );
        assert_eq!(to_stored(Path::new(r"\\?\D:\Media")), "D:/Media");
        assert_eq!(
            to_stored(Path::new(r"\\?\UNC\nas\share\x")),
            "//nas/share/x"
        );
        assert_eq!(to_native("D:/Media/TV"), PathBuf::from(r"D:\Media\TV"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_absolute_and_relative() {
        assert_eq!(
            absolute("D:/Media/TV", "Show/a.mkv"),
            "D:/Media/TV/Show/a.mkv"
        );
        assert_eq!(
            absolute(r"D:\Media\TV", "/Show/a.mkv"),
            "D:/Media/TV/Show/a.mkv"
        );
        assert_eq!(
            relative(r"D:\Media\TV\Show\a.mkv", "D:/Media/TV"),
            "Show/a.mkv"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_relative_ignores_drive_case_and_trailing_sep() {
        assert_eq!(
            relative("D:/Media/TV/Show/a.mkv", r"d:\Media\TV\"),
            "Show/a.mkv"
        );
        assert_eq!(relative("E:/x/a.mkv", "D:/Media"), "E:/x/a.mkv");
        // A sibling whose name extends the root's last segment is not under it.
        assert_eq!(
            relative("D:/Media/TV2/a.mkv", "D:/Media/TV"),
            "D:/Media/TV2/a.mkv"
        );
    }
}

//! Whether two local paths are the same file, or on the same volume.
//!
//! Unix compares device and inode numbers. Windows has no stable equivalent
//! in `std`: `same_file` asks the OS through file handles (the `same-file`
//! crate) and `same_volume` compares the volume prefix (drive letter or UNC
//! share) of the canonical paths.

use std::path::Path;

/// Whether `a` and `b` are the same file (a hard link counts); `false` when
/// either cannot be read.
#[cfg(unix)]
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    ma.dev() == mb.dev() && ma.ino() == mb.ino()
}

/// Whether `a` and `b` are the same file (a hard link counts); `false` when
/// either cannot be read.
#[cfg(not(unix))]
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    same_file::is_same_file(a, b).unwrap_or(false)
}

/// Whether `a` and `b` live on the same filesystem; `false` when either
/// cannot be read.
#[cfg(unix)]
pub(crate) fn same_volume(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    ma.dev() == mb.dev()
}

/// Whether `a` and `b` live on the same volume; `false` when either cannot
/// be read.
#[cfg(not(unix))]
pub(crate) fn same_volume(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => same_volume_prefix(&a, &b),
        _ => false,
    }
}

/// Whether two paths start with the same volume prefix: the drive letter
/// compares case-insensitively, a UNC server and share exactly; verbatim
/// (`\\?\`) and plain forms are equal.
#[cfg(windows)]
pub(crate) fn same_volume_prefix(a: &Path, b: &Path) -> bool {
    let (Some(a), Some(b)) = (volume_key(a), volume_key(b)) else {
        return false;
    };
    a == b
}

#[cfg(windows)]
fn volume_key(path: &Path) -> Option<String> {
    use std::path::{Component, Prefix};
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return None;
    };
    match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            Some(char::from(letter).to_ascii_uppercase().to_string())
        }
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => Some(format!(
            "//{}/{}",
            server.to_string_lossy(),
            share.to_string_lossy()
        )),
        _ => None,
    }
}

/// Without volume prefixes (macOS and other non-Unix, non-Windows targets
/// never reach here: macOS is Unix).
#[cfg(all(not(unix), not(windows)))]
pub(crate) fn same_volume_prefix(_a: &Path, _b: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_file_true_for_hardlink_false_for_copy() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, c) = (
            dir.path().join("a"),
            dir.path().join("b"),
            dir.path().join("c"),
        );
        std::fs::write(&a, b"x").unwrap();
        std::fs::hard_link(&a, &b).unwrap();
        std::fs::copy(&a, &c).unwrap();
        assert!(same_file(&a, &b));
        assert!(!same_file(&a, &c));
        assert!(!same_file(&a, &dir.path().join("missing")));
    }

    #[test]
    fn same_volume_true_within_tempdir() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        std::fs::write(&a, b"x").unwrap();
        assert!(same_volume(&a, dir.path()));
        assert!(!same_volume(&a, &dir.path().join("missing")));
    }

    #[cfg(windows)]
    #[test]
    fn same_filesystem_compares_volume_prefix() {
        assert!(!same_volume_prefix(Path::new(r"C:\a"), Path::new(r"D:\b")));
        assert!(same_volume_prefix(Path::new(r"c:\a"), Path::new(r"C:\b")));
        assert!(same_volume_prefix(
            Path::new(r"\\?\C:\a"),
            Path::new(r"C:\b")
        ));
        assert!(same_volume_prefix(
            Path::new(r"\\nas\media\a"),
            Path::new(r"\\?\UNC\nas\media\b")
        ));
        assert!(!same_volume_prefix(
            Path::new(r"\\nas\media\a"),
            Path::new(r"\\nas\other\b")
        ));
    }
}

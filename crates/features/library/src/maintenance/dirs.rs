//! Path normalization, containment, and empty-directory pruning under a
//! library root (`Mydia.Library.Dirs`).

use std::path::{Component, Path, PathBuf};

/// `Path.expand/1` for a local path (lexically normalized), or an `s3://` URI
/// with its trailing slash trimmed (`Dirs.normalize/1`).
pub fn normalize(path: &str) -> String {
    if path.starts_with("s3://") {
        return path.trim_end_matches('/').to_owned();
    }
    let p = Path::new(path);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(p)
    };
    // A Windows drive or share prefix is kept (and `..` never removes it);
    // the result is a stored path: `/a/b`, or `C:/a/b` on Windows.
    let mut prefix = String::new();
    let mut stack: Vec<String> = Vec::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(p) => {
                prefix = mydia_core::paths::to_stored(Path::new(p.as_os_str()));
            }
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                stack.pop();
            }
            Component::Normal(part) => stack.push(part.to_string_lossy().into_owned()),
        }
    }
    format!("{prefix}/{}", stack.join("/"))
}

/// True when `path` sits strictly below `root`. A path is never inside itself
/// (`Dirs.inside?/2`).
pub fn inside(path: &str, root: &str) -> bool {
    let norm_root = normalize(root);
    let prefix = norm_root.trim_end_matches('/');
    let norm_path = normalize(path);
    norm_path.starts_with(&format!("{prefix}/"))
}

/// Confines `dest` to `root` (equal to `root` or strictly inside it).
pub fn confine(dest: &str, root: Option<&str>) -> Result<(), String> {
    let Some(root) = root else {
        return Ok(());
    };
    let expanded = normalize(dest);
    let root_expanded = normalize(root);
    let prefix = root_expanded.trim_end_matches('/');
    if expanded == root_expanded || expanded.starts_with(&format!("{prefix}/")) {
        Ok(())
    } else {
        Err(format!("path_escape:{dest}"))
    }
}

/// Joins a library root (local or `s3://`) with a relative path.
pub fn join_storage(root: &str, rel: &str) -> String {
    if root.starts_with("s3://") {
        let r = root.trim_end_matches('/');
        let rel = rel.trim_start_matches('/');
        if rel.is_empty() {
            r.to_owned()
        } else {
            format!("{r}/{rel}")
        }
    } else {
        mydia_core::paths::absolute(root, rel)
    }
}

/// The last part of a stored path.
pub(crate) fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Computes `path` relative to `root` (`Path.relative_to/2` semantics).
pub fn relative_to(path: &str, root: &str) -> String {
    if path.starts_with("s3://") || root.starts_with("s3://") {
        let prefix = format!("{}/", root.trim_end_matches('/'));
        return path
            .strip_prefix(&prefix)
            .unwrap_or(path)
            .trim_start_matches('/')
            .to_owned();
    }
    let norm_path = normalize(path);
    let norm_root = normalize(root);
    let rel = mydia_core::paths::relative(&norm_path, &norm_root);
    if rel == norm_path {
        path.to_owned()
    } else {
        rel
    }
}

/// Removes `dir` if empty, then its parent, stopping at `root`
/// (`Dirs.prune_empty/2`). Does nothing for `s3://` paths.
pub async fn prune_empty(dir: &str, root: &str) {
    if dir.starts_with("s3://") || root.starts_with("s3://") {
        return;
    }
    let mut current = normalize(dir);
    let norm_root = normalize(root);
    while inside(&current, &norm_root) {
        let Ok(mut rd) = tokio::fs::read_dir(&current).await else {
            break;
        };
        let Ok(None) = rd.next_entry().await else {
            break;
        };
        if tokio::fs::remove_dir(&current).await.is_err() {
            break;
        }
        let Some(parent) = Path::new(&current).parent() else {
            break;
        };
        current = mydia_core::paths::to_stored(parent);
    }
}

//! Directory suggestions for a path an admin types
//! (`Mydia.Library.DirectoryBrowser`): one directory's immediate
//! subdirectories, never files and never recursive.

use mydia_core::paths::{split_root, to_native, to_stored};

const MAX_SUGGESTIONS: usize = 25;

/// `DirectoryBrowser.suggest/1`: the subdirectories a partly typed stored path
/// may mean. An empty or relative input lists the top-level directories, and a
/// missing or unreadable parent nothing.
#[must_use]
pub fn suggest(input: &str) -> Vec<String> {
    let (parent, prefix) = if split_root(input).is_some() {
        input
            .rfind('/')
            .map_or((input, ""), |slash| input.split_at(slash + 1))
    } else {
        ("/", "")
    };
    let Ok(entries) = std::fs::read_dir(to_native(parent)) else {
        return Vec::new();
    };
    let mut found: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
        // Follows links, as `File.dir?/1` does.
        .filter(|entry| entry.path().is_dir())
        .map(|entry| to_stored(&entry.path()))
        .collect();
    found.sort();
    found.truncate(MAX_SUGGESTIONS);
    found
}

#[cfg(test)]
mod tests {
    use super::{MAX_SUGGESTIONS, suggest};
    use mydia_core::paths::to_stored;

    #[test]
    fn suggests_matching_subdirectories_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = to_stored(dir.path());
        for name in ["movies", "more", "shows", "movies/inner"] {
            std::fs::create_dir(dir.path().join(name)).unwrap();
        }
        std::fs::write(dir.path().join("mo.txt"), "").unwrap();

        assert_eq!(
            suggest(&format!("{root}/")),
            ["more", "movies", "shows"].map(|name| format!("{root}/{name}"))
        );
        assert_eq!(
            suggest(&format!("{root}/mo")),
            ["more", "movies"].map(|name| format!("{root}/{name}"))
        );
        assert_eq!(
            suggest(&format!("{root}/movies/")),
            [format!("{root}/movies/inner")]
        );
        assert!(suggest(&format!("{root}/missing/x")).is_empty());
    }

    #[test]
    fn caps_the_list() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..30 {
            std::fs::create_dir(dir.path().join(format!("d{n:02}"))).unwrap();
        }
        assert_eq!(
            suggest(&format!("{}/", to_stored(dir.path()))).len(),
            MAX_SUGGESTIONS
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_empty_or_relative_input_lists_the_top_level() {
        assert!(!suggest("").is_empty());
        assert_eq!(suggest("relative/x"), suggest(""));
    }
}

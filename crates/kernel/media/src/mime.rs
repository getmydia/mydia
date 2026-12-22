//! Port of `RangeHelper.get_mime_type/1`.

use std::path::Path;

/// The video MIME type for a file's extension; unknown extensions are
/// `video/mp4`, as in Elixir.
pub fn for_path(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("m4v") => "video/x-m4v",
        Some("mkv") => "video/x-matroska",
        Some("avi") => "video/x-msvideo",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("wmv") => "video/x-ms-wmv",
        Some("flv") => "video/x-flv",
        Some("ts") => "video/mp2t",
        _ => "video/mp4",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_extensions_case_insensitively() {
        assert_eq!(for_path(Path::new("/a/b.MKV")), "video/x-matroska");
        assert_eq!(for_path(Path::new("a.ts")), "video/mp2t");
        assert_eq!(for_path(Path::new("a.mp4")), "video/mp4");
        assert_eq!(for_path(Path::new("a.unknown")), "video/mp4");
        assert_eq!(for_path(Path::new("noext")), "video/mp4");
    }
}

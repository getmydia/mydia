//! `Mydia.Subtitles.Archive`: the first subtitle of a ZIP held in memory.
//! Nothing is written to disk; entry names are checked before use and the
//! expanded size is capped.

use std::io::{Cursor, Read as _};
use std::path::{Component, Path};

/// 20 MB expanded (`@max_total_bytes`, inclusive).
pub const MAX_TOTAL_BYTES: u64 = 20_000_000;

/// `@subtitle_extensions`.
pub const SUBTITLE_EXTENSIONS: [&str; 5] = [".srt", ".ass", ".ssa", ".vtt", ".sub"];

/// Why an archive was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveError {
    Invalid,
    UnsafeEntry,
    TooLarge,
    NoSubtitle,
}

impl ArchiveError {
    /// The Elixir reason atom.
    pub fn inspect(self) -> &'static str {
        match self {
            Self::Invalid => ":invalid_archive",
            Self::UnsafeEntry => ":unsafe_archive_entry",
            Self::TooLarge => ":archive_too_large",
            Self::NoSubtitle => ":no_subtitle_in_archive",
        }
    }
}

/// Starts with the ZIP local file header magic.
pub fn is_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x50, 0x4B, 0x03, 0x04])
}

fn unsafe_name(name: &str) -> bool {
    let path = Path::new(name);
    name.starts_with('/')
        || path.is_absolute()
        || path.components().any(|c| matches!(c, Component::ParentDir))
        || name.split(['/', '\\']).any(|part| part == "..")
}

fn subtitle_name(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            SUBTITLE_EXTENSIONS.contains(&format!(".{}", ext.to_lowercase()).as_str())
        })
}

/// `extract_subtitle/1`: the first subtitle entry's name and content.
pub fn extract_subtitle(bytes: &[u8]) -> Result<(String, Vec<u8>), ArchiveError> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| ArchiveError::Invalid)?;
    let mut names = Vec::with_capacity(zip.len());
    let mut declared: u64 = 0;
    for i in 0..zip.len() {
        let entry = zip.by_index_raw(i).map_err(|_| ArchiveError::Invalid)?;
        let name = String::from_utf8_lossy(entry.name_raw()).into_owned();
        declared = declared.saturating_add(entry.size());
        names.push(name);
    }
    if names.iter().any(|n| unsafe_name(n)) {
        return Err(ArchiveError::UnsafeEntry);
    }
    if declared >= MAX_TOTAL_BYTES {
        tracing::warn!(
            bytes = declared,
            "Rejected subtitle archive on declared size"
        );
        return Err(ArchiveError::TooLarge);
    }
    let mut total: u64 = 0;
    let mut found = None;
    for (i, name) in names.iter().enumerate() {
        let mut entry = zip.by_index(i).map_err(|_| ArchiveError::Invalid)?;
        let mut content = Vec::new();
        (&mut entry)
            .take(MAX_TOTAL_BYTES - total.min(MAX_TOTAL_BYTES) + 1)
            .read_to_end(&mut content)
            .map_err(|_| ArchiveError::Invalid)?;
        total = total.saturating_add(content.len() as u64);
        if total >= MAX_TOTAL_BYTES {
            tracing::warn!(bytes = total, "Rejected oversized subtitle archive");
            return Err(ArchiveError::TooLarge);
        }
        if found.is_none() && subtitle_name(name) && !entry.is_dir() {
            found = Some((name.clone(), content));
        }
    }
    found.ok_or(ArchiveError::NoSubtitle)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test")]
    use std::io::Write as _;

    use super::*;

    fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
        for (name, body) in entries {
            out.start_file(*name, options).unwrap();
            out.write_all(body).unwrap();
        }
        out.finish().unwrap().into_inner()
    }

    #[test]
    fn first_subtitle_entry_wins() {
        let bytes = zip(&[
            ("readme.txt", b"hi"),
            ("Show.S01E01.en.SRT", b"1\n"),
            ("b.srt", b"2"),
        ]);
        assert!(is_zip(&bytes));
        assert_eq!(
            extract_subtitle(&bytes).unwrap(),
            ("Show.S01E01.en.SRT".to_owned(), b"1\n".to_vec())
        );
    }

    #[test]
    fn refusals() {
        assert_eq!(
            extract_subtitle(b"PK\x03\x04junk"),
            Err(ArchiveError::Invalid)
        );
        assert_eq!(
            extract_subtitle(&zip(&[("../evil.srt", b"x")])),
            Err(ArchiveError::UnsafeEntry)
        );
        assert_eq!(
            extract_subtitle(&zip(&[("/abs.srt", b"x")])),
            Err(ArchiveError::UnsafeEntry)
        );
        assert_eq!(
            extract_subtitle(&zip(&[("notes.txt", b"x")])),
            Err(ArchiveError::NoSubtitle)
        );
        let big = vec![b'a'; 20_000_000];
        assert_eq!(
            extract_subtitle(&zip(&[("big.srt", &big)])),
            Err(ArchiveError::TooLarge)
        );
    }
}

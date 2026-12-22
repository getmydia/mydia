//! `MetadataRelay.Subtitles.Archive`: the first subtitle inside a ZIP held in
//! memory. Nothing is written to disk.
//!
//! The checks run in Elixir's order: the central directory is listed
//! (`:zip.zip_list_dir`), every entry name is checked for an absolute or
//! parent-relative path, the declared uncompressed sizes must sum below the
//! cap, then every entry is expanded (`:zip.unzip(binary, [:memory])`, which
//! verifies each CRC) and the expanded total must also stay below the cap.
//! The first entry, in central directory order, whose extension is a subtitle
//! extension is the answer.
//!
//! The `zip` crate reads the central directory; entry data is expanded here
//! (stored or deflated, the methods OTP's `:zip` reads) so that expansion is
//! bounded by the cap rather than by the entry's declared size, which an
//! archive may understate.
//!
//! Deviations: expansion stops as soon as the running total reaches the cap,
//! so an archive that is both oversized and corrupt further on is
//! `ArchiveTooLarge` where Elixir reports `InvalidArchive`. The `zip` crate
//! keys entries by name, so of two entries with the same name only one is
//! seen. Archives OTP's reader refuses but the `zip` crate accepts (ZIP64,
//! for one) are read.

use std::io::{Cursor, Read};

use flate2::Crc;
use flate2::read::DeflateDecoder;
use mydia_core::error::{Classify, ErrorKind};
use zip::{CompressionMethod, ZipArchive};

/// `@max_total_bytes`: 20 MB expanded; reaching it is already too large.
pub const MAX_TOTAL_BYTES: u64 = 20_000_000;

/// `@subtitle_extensions`.
const SUBTITLE_EXTENSIONS: [&str; 5] = [".srt", ".ass", ".ssa", ".vtt", ".sub"];

/// `@zip_magic`.
const ZIP_MAGIC: [u8; 4] = [0x50, 0x4B, 0x03, 0x04];

/// The general purpose flag bit that marks a UTF-8 entry name.
const UTF8_NAME_FLAG: u16 = 1 << 11;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ArchiveError {
    /// `:invalid_archive`
    #[error("invalid archive")]
    InvalidArchive,
    /// `:unsafe_archive_entry`
    #[error("unsafe archive entry")]
    UnsafeArchiveEntry,
    /// `:archive_too_large`
    #[error("archive too large")]
    ArchiveTooLarge,
    /// `:no_subtitle_in_archive`
    #[error("no subtitle in archive")]
    NoSubtitleInArchive,
}

impl ArchiveError {
    /// The atom Elixir names this error with.
    pub fn atom(self) -> &'static str {
        match self {
            ArchiveError::InvalidArchive => "invalid_archive",
            ArchiveError::UnsafeArchiveEntry => "unsafe_archive_entry",
            ArchiveError::ArchiveTooLarge => "archive_too_large",
            ArchiveError::NoSubtitleInArchive => "no_subtitle_in_archive",
        }
    }
}

impl Classify for ArchiveError {
    fn kind(&self) -> ErrorKind {
        match self {
            ArchiveError::NoSubtitleInArchive => ErrorKind::NotFound,
            ArchiveError::InvalidArchive
            | ArchiveError::UnsafeArchiveEntry
            | ArchiveError::ArchiveTooLarge => ErrorKind::Invalid,
        }
    }
}

/// `Archive.zip?/1`: the binary starts with the local file header magic.
pub fn is_zip(binary: &[u8]) -> bool {
    binary.starts_with(&ZIP_MAGIC)
}

/// One central directory entry as `list_entries/1` sees it.
struct Listed {
    /// `to_string(name)` of OTP's charlist.
    name: String,
    declared_size: u64,
}

/// `Archive.extract_subtitle/1`: the name (as Elixir's `to_string/1` gives
/// it, not yet sanitised) and content of the first subtitle entry.
pub fn unwrap(zip: &[u8]) -> Result<(String, Vec<u8>), ArchiveError> {
    let mut archive =
        ZipArchive::new(Cursor::new(zip)).map_err(|_| ArchiveError::InvalidArchive)?;
    let listing = list_entries(&mut archive)?;

    // check_entry_names/1
    if listing.iter().any(|entry| unsafe_name(&entry.name)) {
        return Err(ArchiveError::UnsafeArchiveEntry);
    }

    // check_declared_size/1
    let declared = listing
        .iter()
        .fold(0u64, |acc, entry| acc.saturating_add(entry.declared_size));
    if declared >= MAX_TOTAL_BYTES {
        tracing::warn!(
            bytes = declared,
            "Rejected subtitle archive on declared size"
        );
        return Err(ArchiveError::ArchiveTooLarge);
    }

    // unzip/1, check_total_size/1 and find_subtitle/1 in one pass: every
    // entry is expanded (and its CRC checked), the first subtitle is kept.
    let mut total = 0u64;
    let mut found: Option<(String, Vec<u8>)> = None;
    for (index, entry) in listing.into_iter().enumerate() {
        let allowed = MAX_TOTAL_BYTES - total;
        let content = expand(&mut archive, index, allowed)?;
        let size = content.len() as u64;
        if size >= allowed {
            tracing::warn!(bytes = total + size, "Rejected oversized subtitle archive");
            return Err(ArchiveError::ArchiveTooLarge);
        }
        total += size;
        if found.is_none() && is_subtitle(&entry.name) {
            found = Some((entry.name, content));
        }
    }
    found.ok_or(ArchiveError::NoSubtitleInArchive)
}

fn list_entries(archive: &mut ZipArchive<Cursor<&[u8]>>) -> Result<Vec<Listed>, ArchiveError> {
    (0..archive.len())
        .map(|index| {
            let file = archive
                .by_index_raw(index)
                .map_err(|_| ArchiveError::InvalidArchive)?;
            let utf8 = file.flags().as_u16() & UTF8_NAME_FLAG != 0;
            Ok(Listed {
                name: otp_name(file.name_raw(), utf8)?,
                declared_size: file.size(),
            })
        })
        .collect()
}

/// `to_string/1` of the charlist OTP gives for an entry name: the bytes as
/// Unicode when the UTF-8 flag is set (OTP refuses the archive when they are
/// not UTF-8), else each byte as one code point (Latin-1).
fn otp_name(raw: &[u8], utf8: bool) -> Result<String, ArchiveError> {
    if utf8 {
        return std::str::from_utf8(raw)
            .map(str::to_owned)
            .map_err(|_| ArchiveError::InvalidArchive);
    }
    Ok(raw.iter().map(|&b| char::from(b)).collect())
}

/// `String.starts_with?(name, "/") or Path.type(name) == :absolute or
/// ".." in Path.split(name)`.
fn unsafe_name(name: &str) -> bool {
    name.starts_with('/') || name.split('/').any(|part| part == "..")
}

/// `Path.extname/1` downcased is one of [`SUBTITLE_EXTENSIONS`].
fn is_subtitle(name: &str) -> bool {
    let ext = extname(name).to_lowercase();
    SUBTITLE_EXTENSIONS.contains(&ext.as_str())
}

/// `Path.extname/1`: from the last dot of the part after the last `/`, or
/// empty when that part has no dot or only a leading one (`x.srt/` has none).
pub(crate) fn extname(path: &str) -> &str {
    let file = path.rsplit('/').next().unwrap_or("");
    match file.rfind('.') {
        None | Some(0) => "",
        Some(pos) => &file[pos..],
    }
}

/// Expands entry `index` (stored or deflated), reading at most `allowed`
/// bytes. A result of `allowed` bytes means the cap was reached; otherwise
/// the entry was read to its end and its CRC checked.
fn expand(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    index: usize,
    allowed: u64,
) -> Result<Vec<u8>, ArchiveError> {
    let file = archive
        .by_index_raw(index)
        .map_err(|_| ArchiveError::InvalidArchive)?;
    if file.encrypted() {
        return Err(ArchiveError::InvalidArchive);
    }
    let expected_crc = file.crc32();
    let mut content = Vec::new();
    let read = match file.compression() {
        CompressionMethod::Stored => file.take(allowed).read_to_end(&mut content),
        CompressionMethod::Deflated => DeflateDecoder::new(file)
            .take(allowed)
            .read_to_end(&mut content),
        _ => return Err(ArchiveError::InvalidArchive),
    };
    read.map_err(|_| ArchiveError::InvalidArchive)?;
    if (content.len() as u64) < allowed {
        let mut crc = Crc::new();
        crc.update(&content);
        if crc.sum() != expected_crc {
            return Err(ArchiveError::InvalidArchive);
        }
    }
    Ok(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Path.extname/1` at the pin, per input.
    #[test]
    fn extname_matches_elixir() {
        for (path, ext) in [
            ("..srt", ".srt"),
            ("a..srt", ".srt"),
            ("dir.srt/x", ""),
            ("x.srt/", ""),
            (".a.srt", ".srt"),
            (".srt", ""),
            ("a/.srt", ""),
            ("a/b.srt", ".srt"),
            ("a\\b.srt", ".srt"),
            ("b.srt.", "."),
            ("a.Srt", ".Srt"),
        ] {
            assert_eq!(extname(path), ext, "path {path:?}");
        }
    }

    #[test]
    fn a_name_without_the_utf8_flag_is_latin1() {
        assert_eq!(otp_name(&[0xC3, 0xA9], false).unwrap(), "Ã©");
        assert_eq!(otp_name(&[0xC3, 0xA9], true).unwrap(), "é");
        assert_eq!(otp_name(&[0xFF], true), Err(ArchiveError::InvalidArchive));
    }
}

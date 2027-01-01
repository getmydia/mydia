//! Verifying a downloaded archive's SHA-256 and extracting only the wanted
//! tool executables from it. Archive entry paths are never used as output
//! paths: an entry is matched by its file-name component alone and always
//! lands at `<dest_dir>/<binary name>`.

use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flate2::read::GzDecoder;
use mydia_media::ToolName;
use sha2::{Digest as _, Sha256};

use super::manifest::ArchiveKind;

/// Why a pinned tool archive could not be verified or extracted.
#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("checksum mismatch: expected {expected}, computed {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("archive error: {0}")]
    Archive(String),
    #[error("file error: {0}")]
    Io(String),
    #[error("archive expands beyond {0} bytes")]
    TooLarge(u64),
    #[error("archive is missing required tool `{0}`")]
    MissingTool(String),
}

impl From<std::io::Error> for ToolError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

fn archive_error(error: impl std::fmt::Display) -> ToolError {
    ToolError::Archive(error.to_string())
}

/// Checks that the file at `path` has the SHA-256 `expected_hex` (case
/// insensitive). Reads in chunks, never buffers the archive.
pub fn verify_sha256(path: &Path, expected_hex: &str) -> Result<(), ToolError> {
    let mut file = File::open(path).map_err(ToolError::from)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(ToolError::from)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut actual = String::with_capacity(64);
    for byte in digest {
        let _ = write!(actual, "{byte:02x}");
    }
    if expected_hex.eq_ignore_ascii_case(&actual) {
        Ok(())
    } else {
        Err(ToolError::ChecksumMismatch {
            expected: expected_hex.to_owned(),
            actual,
        })
    }
}

/// Extracts each of `wanted` from the zip or tar.gz archive at `path` into
/// `dest_dir`. Only regular-file entries whose file-name component equals
/// the tool's expected binary name are considered; every other entry and all
/// path components are ignored. Each binary is streamed to a staged
/// temporary file in `dest_dir`, made executable (`0755` on Unix; the default
/// ACL on Windows) and committed into place only after every requested tool
/// has been found, within a total `max_bytes` uncompressed cap. A missing
/// tool, a malformed archive or a commit failure leaves existing binaries
/// untouched.
pub fn extract_tools(
    path: &Path,
    kind: ArchiveKind,
    wanted: &[ToolName],
    dest_dir: &Path,
    max_bytes: u64,
) -> Result<Vec<ToolName>, ToolError> {
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    std::fs::create_dir_all(dest_dir).map_err(ToolError::from)?;
    let mut extractor = Extractor {
        wanted,
        dest_dir,
        staged: Vec::new(),
        extracted: 0,
        max_bytes,
    };
    match kind {
        ArchiveKind::Zip => extractor.extract_zip(path)?,
        ArchiveKind::TarGz => extractor.extract_tar_gz(path)?,
    }
    let missing: Vec<&str> = wanted
        .iter()
        .filter(|tool| !extractor.has_staged(**tool))
        .map(ToolName::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(ToolError::MissingTool(missing.join(", ")));
    }
    let staged = std::mem::take(&mut extractor.staged);
    commit_staged(staged, dest_dir)?;
    Ok(wanted.to_vec())
}

/// Extracts the one regular file named `file_name` from the archive at `path`
/// to `dest`, executable and at most `max_bytes` long. Entry paths are ignored,
/// as in [`extract_tools`]; `dest` must not exist.
pub(crate) fn extract_file(
    path: &Path,
    kind: ArchiveKind,
    file_name: &str,
    dest: &Path,
    max_bytes: u64,
) -> Result<(), ToolError> {
    let named = |entry: &str| entry.rsplit(['/', '\\']).next() == Some(file_name);
    let write = |reader: &mut dyn Read| {
        let file = OpenOptions::new().write(true).create_new(true).open(dest)?;
        write_temp(file, dest, reader, max_bytes, max_bytes).map(drop)
    };
    let file = File::open(path)?;
    match kind {
        ArchiveKind::Zip => {
            let mut archive = zip::ZipArchive::new(file).map_err(archive_error)?;
            for index in 0..archive.len() {
                let mut entry = archive.by_index(index).map_err(archive_error)?;
                if entry.is_file() && named(&String::from_utf8_lossy(entry.name_raw())) {
                    return write(&mut entry);
                }
            }
        }
        ArchiveKind::TarGz => {
            let mut archive = tar::Archive::new(GzDecoder::new(file));
            for entry in archive.entries().map_err(archive_error)? {
                let mut entry = entry.map_err(archive_error)?;
                let wanted = entry.header().entry_type().is_file()
                    && named(&entry.path().map_err(archive_error)?.to_string_lossy());
                if wanted {
                    return write(&mut entry);
                }
            }
        }
    }
    Err(ToolError::MissingTool(file_name.to_owned()))
}

struct StagedTool {
    tool: ToolName,
    temp: PathBuf,
}

struct Extractor<'a> {
    wanted: &'a [ToolName],
    dest_dir: &'a Path,
    staged: Vec<StagedTool>,
    extracted: u64,
    max_bytes: u64,
}

impl Drop for Extractor<'_> {
    fn drop(&mut self) {
        for staged in &self.staged {
            let _ = std::fs::remove_file(&staged.temp);
        }
    }
}

impl Extractor<'_> {
    fn has_staged(&self, tool: ToolName) -> bool {
        self.staged.iter().any(|staged| staged.tool == tool)
    }

    fn match_basename(&self, entry_name: &str) -> Option<ToolName> {
        let basename = entry_name.rsplit(['/', '\\']).next()?;
        self.wanted
            .iter()
            .copied()
            .find(|tool| !self.has_staged(*tool) && tool.binary_name() == basename)
    }

    fn ensure_room(&self, declared: u64) -> Result<(), ToolError> {
        if self.extracted.saturating_add(declared) > self.max_bytes {
            return Err(ToolError::TooLarge(self.max_bytes));
        }
        Ok(())
    }

    fn extract_zip(&mut self, path: &Path) -> Result<(), ToolError> {
        let file = File::open(path).map_err(ToolError::from)?;
        let mut archive = zip::ZipArchive::new(file).map_err(archive_error)?;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).map_err(archive_error)?;
            if !entry.is_file() {
                continue;
            }
            let name = String::from_utf8_lossy(entry.name_raw()).into_owned();
            if let Some(tool) = self.match_basename(&name) {
                self.ensure_room(entry.size())?;
                self.write_entry(&mut entry, tool)?;
            }
        }
        Ok(())
    }

    fn extract_tar_gz(&mut self, path: &Path) -> Result<(), ToolError> {
        let file = File::open(path).map_err(ToolError::from)?;
        let decoder = GzDecoder::new(file);
        let mut archive = tar::Archive::new(decoder);
        for entry in archive.entries().map_err(archive_error)? {
            let mut entry = entry.map_err(archive_error)?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let name = {
                let entry_path = entry.path().map_err(archive_error)?;
                entry_path.to_string_lossy().into_owned()
            };
            if let Some(tool) = self.match_basename(&name) {
                let size = entry.header().size().map_err(archive_error)?;
                self.ensure_room(size)?;
                self.write_entry(&mut entry, tool)?;
            }
        }
        Ok(())
    }

    fn write_entry(&mut self, reader: &mut impl Read, tool: ToolName) -> Result<(), ToolError> {
        let binary_name = tool.binary_name();
        let (file, temp) = create_temp_file(self.dest_dir, binary_name)?;
        let remaining = self.max_bytes.saturating_sub(self.extracted);
        match write_temp(file, &temp, reader, remaining, self.max_bytes) {
            Ok(written) => {
                self.extracted = self.extracted.saturating_add(written);
                self.staged.push(StagedTool { tool, temp });
                Ok(())
            }
            Err(error) => {
                let _ = std::fs::remove_file(&temp);
                Err(error)
            }
        }
    }
}

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn create_temp_file(dest_dir: &Path, binary_name: &str) -> Result<(File, PathBuf), ToolError> {
    for _ in 0..128 {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = dest_dir.join(format!(
            ".tmp-{binary_name}-{}-{sequence}",
            std::process::id()
        ));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(ToolError::Io(
        "could not create a unique temporary file".to_owned(),
    ))
}

fn write_temp(
    mut file: File,
    temp: &Path,
    reader: &mut (impl Read + ?Sized),
    limit: u64,
    max_bytes: u64,
) -> Result<u64, ToolError> {
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut written = 0_u64;
    loop {
        let read = reader.read(&mut buffer).map_err(ToolError::from)?;
        if read == 0 {
            break;
        }
        written = written.saturating_add(read as u64);
        if written > limit {
            return Err(ToolError::TooLarge(max_bytes));
        }
        file.write_all(&buffer[..read]).map_err(ToolError::from)?;
    }
    file.flush().map_err(ToolError::from)?;
    drop(file);
    #[cfg(not(unix))]
    let _ = temp;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(temp, std::fs::Permissions::from_mode(0o755))
            .map_err(ToolError::from)?;
    }
    Ok(written)
}

struct CommitEntry {
    temp: PathBuf,
    destination: PathBuf,
    backup: Option<PathBuf>,
    placed: bool,
}

fn commit_staged(staged: Vec<StagedTool>, dest_dir: &Path) -> Result<(), ToolError> {
    let mut entries: Vec<CommitEntry> = staged
        .into_iter()
        .map(|staged| CommitEntry {
            temp: staged.temp,
            destination: dest_dir.join(staged.tool.binary_name()),
            backup: None,
            placed: false,
        })
        .collect();
    let mut failure = None;
    for entry in &mut entries {
        let backup = match unique_backup_path(&entry.destination) {
            Ok(path) => path,
            Err(error) => {
                failure = Some(error);
                break;
            }
        };
        if let Err(error) = place_entry(entry, backup) {
            failure = Some(error);
            break;
        }
    }
    if let Some(error) = failure {
        rollback(&mut entries);
        return Err(error);
    }
    for entry in &mut entries {
        if let Some(backup) = entry.backup.take()
            && let Err(error) = std::fs::remove_file(&backup)
        {
            tracing::warn!(%error, "Media tools: could not remove a replaced binary backup");
        }
    }
    Ok(())
}

fn unique_backup_path(destination: &Path) -> Result<PathBuf, ToolError> {
    let parent = destination.parent().unwrap_or_else(|| Path::new("."));
    let name = destination.file_name().map_or_else(
        || "tool".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    for _ in 0..128 {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".bak-{name}-{}-{sequence}", std::process::id()));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(ToolError::Io(
        "could not create a unique backup file name".to_owned(),
    ))
}

fn place_entry(entry: &mut CommitEntry, backup: PathBuf) -> Result<(), ToolError> {
    if entry.destination.exists() {
        std::fs::rename(&entry.destination, &backup).map_err(ToolError::from)?;
        entry.backup = Some(backup);
    }
    match std::fs::rename(&entry.temp, &entry.destination) {
        Ok(()) => {
            entry.placed = true;
            Ok(())
        }
        Err(error) => {
            if let Some(backup) = entry.backup.take() {
                restore_backup(&backup, &entry.destination);
            }
            Err(error.into())
        }
    }
}

fn rollback(entries: &mut [CommitEntry]) {
    for entry in entries.iter_mut().rev() {
        if entry.placed {
            let _ = std::fs::remove_file(&entry.destination);
            entry.placed = false;
        }
        if let Some(backup) = entry.backup.take() {
            restore_backup(&backup, &entry.destination);
        }
        let _ = std::fs::remove_file(&entry.temp);
    }
}

fn restore_backup(backup: &Path, destination: &Path) {
    if let Err(error) = std::fs::rename(backup, destination) {
        tracing::warn!(
            %error,
            backup = %backup.display(),
            "Media tools: could not restore the previous binary"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX_BYTES: u64 = 1024 * 1024;

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        let mut out = String::with_capacity(64);
        for byte in hasher.finalize() {
            let _ = write!(out, "{byte:02x}");
        }
        out
    }

    fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, body) in entries {
            writer
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(body).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn tar_gz_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        for (name, body) in entries {
            if name.contains("..") {
                append_raw_name(&mut builder, name, body);
            } else {
                let mut header = tar::Header::new_gnu();
                header.set_size(body.len() as u64);
                header.set_mode(0o644);
                header.set_entry_type(tar::EntryType::Regular);
                builder.append_data(&mut header, *name, *body).unwrap();
            }
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    fn append_raw_name(
        builder: &mut tar::Builder<flate2::write::GzEncoder<Vec<u8>>>,
        name: &str,
        body: &[u8],
    ) {
        let mut header = tar::Header::new_gnu();
        header.set_size(body.len() as u64);
        header.set_mode(0o644);
        header.set_entry_type(tar::EntryType::Regular);
        {
            let old = header.as_old_mut();
            old.name.fill(0);
            old.name[..name.len()].copy_from_slice(name.as_bytes());
        }
        header.set_cksum();
        builder.append(&header, body).unwrap();
    }

    fn dest_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn incompressible(len: usize) -> Vec<u8> {
        let mut state = 0x9E37_79B9_u32;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state & 0xff) as u8
            })
            .collect()
    }

    #[test]
    fn sha256_verify_accepts_the_hash_and_rejects_another() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("archive");
        std::fs::write(&path, b"pinned bytes").unwrap();
        let good = sha256_hex(b"pinned bytes");
        assert_eq!(good.len(), 64);
        verify_sha256(&path, &good).unwrap();
        verify_sha256(&path, &good.to_uppercase()).unwrap();
        let bad = "0".repeat(64);
        let error = verify_sha256(&path, &bad).unwrap_err();
        assert!(
            matches!(error, ToolError::ChecksumMismatch { .. }),
            "{error:?}"
        );
        assert!(error.to_string().contains("checksum mismatch"));
    }

    #[test]
    fn zip_extracts_only_the_wanted_basename() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("ffmpeg.zip");
        let binary = ToolName::Ffmpeg.binary_name();
        let nested = format!("build/bin/{binary}");
        std::fs::write(
            &archive,
            zip_bytes(&[
                ("build/readme.txt", b"notes"),
                ("../evil", b"escape"),
                (&nested, b"ffmpeg-binary"),
            ]),
        )
        .unwrap();
        let dest = dir.path().join("tools");
        let found = extract_tools(
            &archive,
            ArchiveKind::Zip,
            &[ToolName::Ffmpeg],
            &dest,
            MAX_BYTES,
        )
        .unwrap();
        assert_eq!(found, [ToolName::Ffmpeg]);
        assert_eq!(dest_names(&dest), [binary.to_owned()]);
        assert_eq!(std::fs::read(dest.join(binary)).unwrap(), b"ffmpeg-binary");
        assert!(!dir.path().join("evil").exists());
        assert!(!dest.join("evil").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dest.join(binary))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
        }
    }

    #[test]
    fn tar_gz_extracts_wanted_binary_and_ignores_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("fpcalc.tar.gz");
        let binary = ToolName::Fpcalc.binary_name();
        let nested = format!("chromaprint/{binary}");
        std::fs::write(
            &archive,
            tar_gz_bytes(&[
                ("../evil", b"escape"),
                ("chromaprint/README", b"notes"),
                (&nested, b"fpcalc-binary"),
            ]),
        )
        .unwrap();
        let dest = dir.path().join("tools");
        let found = extract_tools(
            &archive,
            ArchiveKind::TarGz,
            &[ToolName::Fpcalc],
            &dest,
            MAX_BYTES,
        )
        .unwrap();
        assert_eq!(found, [ToolName::Fpcalc]);
        assert_eq!(dest_names(&dest), [binary.to_owned()]);
        assert_eq!(std::fs::read(dest.join(binary)).unwrap(), b"fpcalc-binary");
        assert!(!dir.path().join("evil").exists());
        assert!(!dest.join("evil").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dest.join(binary))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
        }
    }

    #[test]
    fn zip_extracts_two_tools_and_replaces_an_existing_binary() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("ffmpeg-bundle.zip");
        let ffmpeg = ToolName::Ffmpeg.binary_name();
        let ffprobe = ToolName::Ffprobe.binary_name();
        let ffmpeg_path = format!("bin/{ffmpeg}");
        let ffprobe_path = format!("bin/{ffprobe}");
        std::fs::write(
            &archive,
            zip_bytes(&[
                ("bin/other", b"ignored"),
                (&ffmpeg_path, b"new-ffmpeg"),
                (&ffprobe_path, b"new-ffprobe"),
            ]),
        )
        .unwrap();
        let dest = dir.path().join("tools");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join(ffmpeg), b"old-ffmpeg").unwrap();
        let found = extract_tools(
            &archive,
            ArchiveKind::Zip,
            &[ToolName::Ffmpeg, ToolName::Ffprobe],
            &dest,
            MAX_BYTES,
        )
        .unwrap();
        assert_eq!(found, [ToolName::Ffmpeg, ToolName::Ffprobe]);
        let mut expected = vec![ffmpeg.to_owned(), ffprobe.to_owned()];
        expected.sort();
        assert_eq!(dest_names(&dest), expected);
        assert_eq!(std::fs::read(dest.join(ffmpeg)).unwrap(), b"new-ffmpeg");
        assert_eq!(std::fs::read(dest.join(ffprobe)).unwrap(), b"new-ffprobe");
    }

    #[test]
    fn missing_tool_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("empty.zip");
        std::fs::write(&archive, zip_bytes(&[("readme.txt", b"nothing")])).unwrap();
        let dest = dir.path().join("tools");
        let error = extract_tools(
            &archive,
            ArchiveKind::Zip,
            &[ToolName::Ffmpeg],
            &dest,
            MAX_BYTES,
        )
        .unwrap_err();
        assert!(matches!(error, ToolError::MissingTool(_)), "{error:?}");
        assert!(error.to_string().contains("ffmpeg"), "{error}");
        assert!(dest_names(&dest).is_empty());

        let tar = dir.path().join("empty.tar.gz");
        std::fs::write(&tar, tar_gz_bytes(&[("readme.txt", b"nothing")])).unwrap();
        let error = extract_tools(
            &tar,
            ArchiveKind::TarGz,
            &[ToolName::Ffmpeg],
            &dest,
            MAX_BYTES,
        )
        .unwrap_err();
        assert!(matches!(error, ToolError::MissingTool(_)), "{error:?}");
    }

    #[test]
    fn multi_tool_archive_missing_a_tool_leaves_existing_binaries_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("bundle.zip");
        let ffmpeg = ToolName::Ffmpeg.binary_name();
        let ffprobe = ToolName::Ffprobe.binary_name();
        let ffmpeg_path = format!("bin/{ffmpeg}");
        std::fs::write(&archive, zip_bytes(&[(&ffmpeg_path, b"new-ffmpeg")])).unwrap();
        let dest = dir.path().join("tools");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join(ffmpeg), b"old-ffmpeg").unwrap();
        std::fs::write(dest.join(ffprobe), b"old-ffprobe").unwrap();
        let error = extract_tools(
            &archive,
            ArchiveKind::Zip,
            &[ToolName::Ffmpeg, ToolName::Ffprobe],
            &dest,
            MAX_BYTES,
        )
        .unwrap_err();
        assert!(matches!(error, ToolError::MissingTool(_)), "{error:?}");
        let mut expected = vec![ffmpeg.to_owned(), ffprobe.to_owned()];
        expected.sort();
        assert_eq!(dest_names(&dest), expected);
        assert_eq!(std::fs::read(dest.join(ffmpeg)).unwrap(), b"old-ffmpeg");
        assert_eq!(std::fs::read(dest.join(ffprobe)).unwrap(), b"old-ffprobe");
    }

    #[test]
    fn malformed_multi_tool_archive_leaves_existing_binaries_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("bundle.tar.gz");
        let ffmpeg = ToolName::Ffmpeg.binary_name();
        let ffprobe = ToolName::Ffprobe.binary_name();
        let ffmpeg_path = format!("bin/{ffmpeg}");
        let ffprobe_path = format!("bin/{ffprobe}");
        let body = incompressible(64 * 1024);
        let mut bytes = tar_gz_bytes(&[
            (&ffmpeg_path, b"new-ffmpeg"),
            (&ffprobe_path, body.as_slice()),
        ]);
        bytes.truncate(bytes.len() / 2);
        std::fs::write(&archive, bytes).unwrap();
        let dest = dir.path().join("tools");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join(ffmpeg), b"old-ffmpeg").unwrap();
        std::fs::write(dest.join(ffprobe), b"old-ffprobe").unwrap();
        let error = extract_tools(
            &archive,
            ArchiveKind::TarGz,
            &[ToolName::Ffmpeg, ToolName::Ffprobe],
            &dest,
            MAX_BYTES,
        )
        .unwrap_err();
        assert!(
            !matches!(error, ToolError::MissingTool(_)),
            "expected a malformed-archive error, got {error:?}"
        );
        let mut expected = vec![ffmpeg.to_owned(), ffprobe.to_owned()];
        expected.sort();
        assert_eq!(dest_names(&dest), expected);
        assert_eq!(std::fs::read(dest.join(ffmpeg)).unwrap(), b"old-ffmpeg");
        assert_eq!(std::fs::read(dest.join(ffprobe)).unwrap(), b"old-ffprobe");
    }

    #[test]
    fn extraction_is_capped_by_max_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let ffmpeg = ToolName::Ffmpeg.binary_name();
        let ffprobe = ToolName::Ffprobe.binary_name();
        let ffmpeg_path = format!("bin/{ffmpeg}");
        let ffprobe_path = format!("bin/{ffprobe}");
        let dest = dir.path().join("tools");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join(ffmpeg), b"old-ffmpeg").unwrap();

        let archive = dir.path().join("big.zip");
        let body = vec![b'a'; 200];
        std::fs::write(&archive, zip_bytes(&[(&ffmpeg_path, &body)])).unwrap();
        let error =
            extract_tools(&archive, ArchiveKind::Zip, &[ToolName::Ffmpeg], &dest, 100).unwrap_err();
        assert!(matches!(error, ToolError::TooLarge(100)), "{error:?}");
        assert_eq!(dest_names(&dest), [ffmpeg.to_owned()]);
        assert_eq!(std::fs::read(dest.join(ffmpeg)).unwrap(), b"old-ffmpeg");

        // The cap is shared across the tools in one archive.
        let archive = dir.path().join("pair.zip");
        let body = vec![b'b'; 80];
        std::fs::write(
            &archive,
            zip_bytes(&[(&ffmpeg_path, &body), (&ffprobe_path, &body)]),
        )
        .unwrap();
        let error = extract_tools(
            &archive,
            ArchiveKind::Zip,
            &[ToolName::Ffmpeg, ToolName::Ffprobe],
            &dest,
            100,
        )
        .unwrap_err();
        assert!(matches!(error, ToolError::TooLarge(100)), "{error:?}");
        assert_eq!(dest_names(&dest), [ffmpeg.to_owned()]);
        assert_eq!(std::fs::read(dest.join(ffmpeg)).unwrap(), b"old-ffmpeg");
    }

    #[test]
    fn streaming_copy_stops_past_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let temp = dir.path().join("temp");
        let file = File::create(&temp).unwrap();
        let mut reader = std::io::Cursor::new(vec![b'z'; 200]);
        let error = write_temp(file, &temp, &mut reader, 100, 100).unwrap_err();
        assert!(matches!(error, ToolError::TooLarge(100)), "{error:?}");
    }

    #[test]
    fn failed_replace_restores_existing_binary() {
        let dir = tempfile::tempdir().unwrap();
        let ffmpeg = ToolName::Ffmpeg.binary_name();
        let destination = dir.path().join(ffmpeg);
        std::fs::write(&destination, b"old-ffmpeg").unwrap();
        let backup = unique_backup_path(&destination).unwrap();
        let mut entry = CommitEntry {
            temp: dir.path().join("missing-temp-file"),
            destination: destination.clone(),
            backup: None,
            placed: false,
        };
        let error = place_entry(&mut entry, backup).unwrap_err();
        assert!(matches!(error, ToolError::Io(_)), "{error:?}");
        assert!(!entry.placed);
        assert!(entry.backup.is_none());
        assert_eq!(dest_names(dir.path()), [ffmpeg.to_owned()]);
        assert_eq!(std::fs::read(&destination).unwrap(), b"old-ffmpeg");
    }

    #[test]
    fn commit_failure_rolls_back_every_tool() {
        let dir = tempfile::tempdir().unwrap();
        let ffmpeg = ToolName::Ffmpeg.binary_name();
        let ffprobe = ToolName::Ffprobe.binary_name();
        std::fs::write(dir.path().join(ffmpeg), b"old-ffmpeg").unwrap();
        std::fs::write(dir.path().join(ffprobe), b"old-ffprobe").unwrap();
        let new_ffmpeg = dir.path().join("new-ffmpeg.tmp");
        std::fs::write(&new_ffmpeg, b"new-ffmpeg").unwrap();
        let staged = vec![
            StagedTool {
                tool: ToolName::Ffmpeg,
                temp: new_ffmpeg,
            },
            StagedTool {
                tool: ToolName::Ffprobe,
                temp: dir.path().join("missing-ffprobe.tmp"),
            },
        ];
        let error = commit_staged(staged, dir.path()).unwrap_err();
        assert!(matches!(error, ToolError::Io(_)), "{error:?}");
        let mut expected = vec![ffmpeg.to_owned(), ffprobe.to_owned()];
        expected.sort();
        assert_eq!(dest_names(dir.path()), expected);
        assert_eq!(
            std::fs::read(dir.path().join(ffmpeg)).unwrap(),
            b"old-ffmpeg"
        );
        assert_eq!(
            std::fs::read(dir.path().join(ffprobe)).unwrap(),
            b"old-ffprobe"
        );
    }
}

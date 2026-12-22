//! `MetadataRelay.PlayerLogs.Store`: the player log files under
//! `PLAYER_LOGS_DIR`.
//!
//! Paths handed in and out are relative to that directory, `/`-separated:
//! `stream/<device_id>/<YYYY-MM-DD>/<first_t>-<rand>.ndjson.gz` and
//! `reports/<code>/<first_t>-<rand>.ndjson.gz`, `<rand>` being 4 random bytes
//! in lower-case hex. Every segment comes from a validated UUID, a validated
//! report code, a date or an integer, so none can climb out of the root.
//!
//! A file is gzipped (as `:zlib.gzip/1`: level 6, Unix OS byte), written to
//! `<name>.tmp` and renamed into place, so a reader never sees half of one.

use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use chrono::NaiveDate;
use flate2::Compression;
use flate2::read::MultiGzDecoder;

use super::ingest::Meta;
use crate::config::Config;

/// The log directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Store {
        Store { root: root.into() }
    }

    /// The store at `PLAYER_LOGS_DIR`.
    pub fn from_config(config: &Config) -> Store {
        Store::new(config.player_logs_dir.clone())
    }

    /// `Store.root/0`.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `Store.stream_path/3`.
    pub fn stream_path(device_id: &str, date: NaiveDate, first_t: i64) -> String {
        format!(
            "stream/{device_id}/{}/{first_t}-{}.ndjson.gz",
            date.format("%Y-%m-%d"),
            rand_suffix()
        )
    }

    /// `Store.report_path/2`.
    pub fn report_path(code: &str, first_t: i64) -> String {
        format!("reports/{code}/{first_t}-{}.ndjson.gz", rand_suffix())
    }

    /// `Store.meta_path/4`: the report's path when there is a code, else the
    /// device's stream path for `date`.
    pub fn meta_path(meta: &Meta, code: Option<&str>, date: NaiveDate, first_t: i64) -> String {
        match code {
            Some(code) => Store::report_path(code, first_t),
            None => Store::stream_path(&meta.device_id, date, first_t),
        }
    }

    /// The absolute path of `relative`.
    pub fn absolute(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    /// `Store.write/2`: gzips `lines` into `relative` (through `.tmp` and a
    /// rename). Returns the compressed size.
    pub fn write(&self, relative: &str, lines: &[u8]) -> io::Result<u64> {
        let final_path = self.absolute(relative);
        let mut tmp = final_path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        let gz = gzip(lines)?;
        let result = final_path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&tmp, &gz))
            .and_then(|()| std::fs::rename(&tmp, &final_path));
        match result {
            Ok(()) => Ok(gz.len() as u64),
            Err(error) => {
                let _ = std::fs::remove_file(&tmp);
                Err(error)
            }
        }
    }

    /// Writes a stream chunk at a fresh [`Store::stream_path`]: its relative
    /// path and compressed size.
    pub fn write_stream(
        &self,
        device_id: &str,
        date: NaiveDate,
        first_t: i64,
        lines: &[u8],
    ) -> io::Result<(String, u64)> {
        let path = Store::stream_path(device_id, date, first_t);
        let bytes = self.write(&path, lines)?;
        Ok((path, bytes))
    }

    /// Writes a report chunk at a fresh [`Store::report_path`]: its relative
    /// path and compressed size.
    pub fn write_report(
        &self,
        code: &str,
        first_t: i64,
        lines: &[u8],
    ) -> io::Result<(String, u64)> {
        let path = Store::report_path(code, first_t);
        let bytes = self.write(&path, lines)?;
        Ok((path, bytes))
    }

    /// `Store.stream_lines/1`: the file's lines, lazily, each ending in a
    /// newline (the last one only if the file does). Reading blocks: call it
    /// from a blocking task.
    pub fn stream_lines(&self, relative: &str) -> io::Result<Lines> {
        let file = File::open(self.absolute(relative))?;
        Ok(Lines {
            reader: BufReader::new(MultiGzDecoder::new(file)),
            done: false,
        })
    }

    /// `Store.delete/1`: removes the file, ignoring any error.
    pub fn delete(&self, relative: &str) {
        let _ = std::fs::remove_file(self.absolute(relative));
    }

    /// `Store.files_older_than/1`: every `*.gz` and `*.tmp` file under the
    /// root (dot-names skipped, as `Path.wildcard/1` does) last modified before
    /// `cutoff` (POSIX seconds), relative to the root, sorted.
    pub fn files_older_than(&self, cutoff: i64) -> Vec<String> {
        let mut found = Vec::new();
        walk(&self.root, "", &mut found);
        found.retain(|relative| {
            std::fs::metadata(self.absolute(relative))
                .and_then(|meta| meta.modified())
                .is_ok_and(|mtime| posix_seconds(mtime) < cutoff)
        });
        found.sort();
        found
    }
}

/// The lines of one stored file.
pub struct Lines {
    reader: BufReader<MultiGzDecoder<File>>,
    done: bool,
}

impl Iterator for Lines {
    type Item = io::Result<Vec<u8>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let mut line = Vec::new();
        match self.reader.read_until(b'\n', &mut line) {
            Ok(0) => {
                self.done = true;
                None
            }
            Ok(_) => Some(Ok(line)),
            Err(error) => {
                self.done = true;
                Some(Err(error))
            }
        }
    }
}

/// `:zlib.gzip/1`: default level, no name or time, OS byte 3 (Unix).
pub fn gzip(data: &[u8]) -> io::Result<Vec<u8>> {
    let mut encoder = flate2::GzBuilder::new()
        .operating_system(3)
        .write(Vec::with_capacity(data.len() / 4 + 64), Compression::new(6));
    encoder.write_all(data)?;
    encoder.finish()
}

fn rand_suffix() -> String {
    let bytes: [u8; 4] = rand::random();
    lower_hex(&bytes)
}

/// `Base.encode16(bytes, case: :lower)`.
pub(crate) fn lower_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}

fn walk(dir: &Path, prefix: &str, found: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.starts_with('.') {
            continue;
        }
        let relative = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            walk(&entry.path(), &relative, found);
        } else if has_extension(name, "gz") || has_extension(name, "tmp") {
            found.push(relative);
        }
    }
}

/// `*.gz` and `*.tmp` as `Path.wildcard/1` matches them: case-sensitively.
fn has_extension(name: &str, ext: &str) -> bool {
    Path::new(name).extension().and_then(|e| e.to_str()) == Some(ext)
}

fn posix_seconds(time: std::time::SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
        Err(before) => {
            let before: Duration = before.duration();
            -i64::try_from(before.as_secs()).unwrap_or(i64::MAX)
                - i64::from(before.subsec_nanos() > 0)
        }
    }
}

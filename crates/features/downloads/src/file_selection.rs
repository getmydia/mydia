//! `Mydia.Downloads.FileSelection`: which files of a torrent are worth
//! downloading. A file is kept when the importer would take it (a video
//! extension that is not a sample, trailer or extra) or when it is a
//! subtitle.
//!
//! The extension list and sample/trailer/extra detection mirror
//! `Mydia.Downloads.ImportCandidates` and `Mydia.Library.SampleDetector`, so
//! this selection agrees with the importer's own filters.

#![expect(
    clippy::expect_used,
    reason = "static regular expressions are compile-time constants"
)]

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::model::TorrentFile;

/// Video extensions an import accepts (`ImportCandidates.@video_extensions`).
const VIDEO_EXTENSIONS: &[&str] = &[
    ".mkv", ".mp4", ".avi", ".mov", ".wmv", ".flv", ".webm", ".m4v", ".mpg", ".mpeg", ".m2ts",
];

/// Extensions whose sample detection is skipped (`SampleDetector.skip_detection?/1`).
const SKIP_DETECTION_EXTENSIONS: &[&str] = &[".flv", ".strm", ".iso", ".img", ".m2ts"];

/// Subtitle extensions (`FileSelection.@subtitle_extensions`).
const SUBTITLE_EXTENSIONS: &[&str] = &[".srt", ".ass", ".ssa", ".sub", ".idx", ".sup", ".vtt"];

const SAMPLE_FOLDERS: &[&str] = &["sample", "samples"];
const TRAILER_FOLDERS: &[&str] = &["trailers", "trailer"];
const EXTRAS_FOLDERS: &[&str] = &[
    "behind the scenes",
    "deleted scenes",
    "featurettes",
    "interviews",
    "scenes",
    "shorts",
    "other",
    "extras",
];

fn ext_lower(path: &str) -> String {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| format!(".{}", ext.to_ascii_lowercase()))
        .unwrap_or_default()
}

fn basename(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Detection {
    None,
    Sample,
    Trailer,
    Extra,
}

impl Detection {
    fn excluded(self) -> bool {
        !matches!(self, Self::None)
    }
}

fn detect_folder(path: &str) -> Option<Detection> {
    for component in path.split('/') {
        let lower = component.to_ascii_lowercase();
        let lower = lower.as_str();
        if SAMPLE_FOLDERS.contains(&lower) {
            return Some(Detection::Sample);
        }
        if TRAILER_FOLDERS.contains(&lower) {
            return Some(Detection::Trailer);
        }
        if EXTRAS_FOLDERS.contains(&lower) {
            return Some(Detection::Extra);
        }
    }
    None
}

fn detect_filename(path: &str) -> Detection {
    static SAMPLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[.\-_\s]sample(?:\s*\d+)?$").expect("sample pattern"));
    static TRAILER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[.\-_\s]trailer(?:\s*\d+)?$").expect("trailer pattern"));
    static EXTRA: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"[.\-_\s](?:featurette(?:\s*\d+)?|deleted(?:\s+scenes?)?|behind\s*the\s*scenes?|interview(?:s)?|(?:bonus|extra)(?:\s*\d+)?|short(?:s)?|other|scene(?:s)?(?:\s*\d+)?)$",
        )
        .expect("extra pattern")
    });
    let stem = Path::new(path)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(path);
    if SAMPLE.is_match(stem) {
        return Detection::Sample;
    }
    if TRAILER.is_match(stem) {
        return Detection::Trailer;
    }
    if EXTRA.is_match(stem) {
        return Detection::Extra;
    }
    Detection::None
}

fn detect(path: &str) -> Detection {
    detect_folder(path).unwrap_or_else(|| detect_filename(path))
}

fn skip_detection(path: &str) -> bool {
    SKIP_DETECTION_EXTENSIONS.contains(&ext_lower(path).as_str())
}

/// True when the importer would take the file at `path`
/// (`FileSelection.importable?/1`).
#[must_use]
pub fn importable(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let name = basename(path);
    if !VIDEO_EXTENSIONS.contains(&ext_lower(name).as_str()) {
        return false;
    }
    skip_detection(path) || !detect(path).excluded()
}

/// True when `path` has a subtitle extension, ignoring case
/// (`FileSelection.subtitle?/1`).
#[must_use]
pub fn subtitle(path: &str) -> bool {
    SUBTITLE_EXTENSIONS.contains(&ext_lower(path).as_str())
}

/// The sorted indexes of the files to download (`FileSelection.keep/1`):
/// importable videos and subtitles, or every file when none qualifies, so an
/// unusual release is never reduced to an empty download.
#[must_use]
pub fn keep(files: &[TorrentFile]) -> Vec<u32> {
    let wanted = |file: &&TorrentFile| importable(&file.path) || subtitle(&file.path);
    let mut kept: Vec<u32> = files.iter().filter(wanted).map(|file| file.index).collect();
    if kept.is_empty() {
        kept = files.iter().map(|file| file.index).collect();
    }
    kept.sort_unstable();
    kept
}

/// True when at least one of the files at `indexes` is a video the importer
/// would take (`FileSelection.keeps_video?/2`).
#[must_use]
pub fn keeps_video(files: &[TorrentFile], indexes: &[u32]) -> bool {
    files
        .iter()
        .any(|file| indexes.contains(&file.index) && importable(&file.path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn importable_keeps_videos_and_drops_junk() {
        assert!(importable("Show/Show.S01E01.1080p.mkv"));
        assert!(importable("Movie.mp4"));
        assert!(importable("Sample/sample.mkv.flv"));
        assert!(!importable("Sample/Show.S01E01.mkv"));
        assert!(!importable("Show.S01E01.sample.mkv"));
        assert!(!importable("Extras/featurette.mkv"));
        assert!(!importable("Show.S01E01.nfo"));
        assert!(!importable(""));
    }

    #[test]
    fn subtitles_are_case_insensitive() {
        assert!(subtitle("Show.S01E01.SRT"));
        assert!(subtitle("a/b.ass"));
        assert!(!subtitle("Show.S01E01.mkv"));
    }

    fn files(paths: &[&str]) -> Vec<TorrentFile> {
        paths
            .iter()
            .enumerate()
            .map(|(index, path)| TorrentFile {
                index: u32::try_from(index).unwrap(),
                path: (*path).to_owned(),
                size: 1,
                included: true,
                downloaded: 0,
            })
            .collect()
    }

    #[test]
    fn keep_drops_junk_and_falls_back_to_everything() {
        let release = files(&["a.nfo", "Movie.mkv", "Movie.srt", "Sample/x.mkv"]);
        assert_eq!(keep(&release), [1, 2]);
        assert_eq!(keep(&files(&["a.iso.rar", "b.nfo"])), [0, 1]);
        assert!(keep(&[]).is_empty());
    }

    #[test]
    fn keeps_video_needs_one_importable_file() {
        let release = files(&["a.nfo", "Movie.mkv", "Movie.srt", "Sample/x.mkv"]);
        assert!(keeps_video(&release, &[0, 1]));
        assert!(!keeps_video(&release, &[0, 2, 3]));
        assert!(!keeps_video(&release, &[]));
    }
}

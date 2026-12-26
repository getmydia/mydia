//! `Mydia.Downloads.FileSelection`: which files of a torrent are worth
//! downloading. A file is kept when the importer would take it (a video
//! extension that is not a sample, trailer or extra) or when it is a
//! subtitle.
//!
//! The extension list and sample/trailer/extra detection are the ones the
//! importer uses, so this selection agrees with its filters.

use std::path::Path;

use mydia_library::scan::walk::video_file;
use mydia_release_parser::sample_detector;

use crate::model::TorrentFile;

/// Subtitle extensions (`FileSelection.@subtitle_extensions`).
const SUBTITLE_EXTENSIONS: &[&str] = &[".srt", ".ass", ".ssa", ".sub", ".idx", ".sup", ".vtt"];

fn ext_lower(path: &str) -> String {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| format!(".{}", ext.to_ascii_lowercase()))
        .unwrap_or_default()
}

/// True when the importer would take the file at `path`, which is relative to
/// the torrent (`FileSelection.importable?/1`).
#[must_use]
pub fn importable(path: &str) -> bool {
    if !video_file(Path::new(path)) {
        return false;
    }
    if sample_detector::skip_detection(path) {
        return true;
    }
    let detection = sample_detector::detect(path);
    !(detection.is_sample || detection.is_trailer || detection.is_extra)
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
        assert!(!importable("Show.S01E01-SAMPLE.mkv"));
        assert!(importable("Show.S01E01.ts"));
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

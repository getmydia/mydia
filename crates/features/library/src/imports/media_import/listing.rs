//! What a download delivered (`Mydia.Jobs.MediaImport.Discovery` and
//! `ImportCandidates`): the folder it came in, which of its files an import
//! takes, and the candidate rows a failed import records.

use std::collections::HashSet;
use std::path::Path;

use mydia_release_parser::sample_detector;
use serde_json::{Value, json};

use super::content_probe;
use super::placement::SourceFile;
use crate::hooks::DownloadSourceFile;
use crate::maintenance::dirs;
use crate::scan::walk::video_file;

/// The files of a download still to import, and the folder it came in.
pub(crate) struct Listing<'a> {
    pub files: Vec<SourceFile>,
    pub root: &'a str,
}

impl Listing<'_> {
    /// The files an import into a library of `library_type` takes.
    pub(crate) fn wanted(&self, library_type: &str) -> Vec<SourceFile> {
        let by_type = self
            .files
            .iter()
            .filter(|file| importable(file, library_type))
            .cloned()
            .collect();
        filter_extras_and_samples(by_type, self.root)
    }
}

fn importable(file: &SourceFile, library_type: &str) -> bool {
    match library_type {
        "movies" | "series" | "mixed" => video_file(Path::new(&file.name)),
        _ => true,
    }
}

fn stored(path: &str) -> String {
    mydia_core::paths::to_stored(Path::new(path))
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// The folder a download's files came in: `save_path` when it holds them all,
/// else the deepest folder they share. Folder names mark samples and extras
/// only below it, so a client that downloads into `/data/other` imports.
///
/// Without a save path nothing tells a release's own folder from the ones
/// above it, so a listing that lies whole inside a sample or trailer folder
/// keeps that folder in view: a lone sample is not the film.
pub(crate) fn download_root(files: &[SourceFile], save_path: Option<&str>) -> String {
    if let Some(save_path) = save_path.filter(|path| !path.is_empty()) {
        if files.iter().all(|file| dirs::inside(&file.path, save_path)) {
            return stored(save_path);
        }
        if let [file] = files
            && dirs::normalize(&file.path) == dirs::normalize(save_path)
        {
            return parent(&stored(&file.path)).to_owned();
        }
    }
    let paths: Vec<String> = files.iter().map(|file| stored(&file.path)).collect();
    let mut root = paths.first().map_or("", |path| parent(path));
    while !root.is_empty()
        && !paths
            .iter()
            .all(|path| path.starts_with(&format!("{root}/")))
    {
        root = parent(root);
    }
    while root
        .rsplit('/')
        .next()
        .is_some_and(sample_or_trailer_folder)
    {
        root = parent(root);
    }
    root.to_owned()
}

fn sample_or_trailer_folder(name: &str) -> bool {
    let detection = sample_detector::detect(&format!("{name}/file"));
    detection.is_sample || detection.is_trailer
}

/// `path` as seen from `root`, for the folder names between the two.
fn below<'a>(path: &'a str, root: &str) -> &'a str {
    path.strip_prefix(root.trim_end_matches('/'))
        .filter(|rest| rest.starts_with('/'))
        .unwrap_or(path)
}

/// Why an import leaves the file at `path` out: it is a sample, a trailer or
/// extra content by its own name or by a folder below `root`.
fn exclusion(path: &str, root: &str) -> Option<String> {
    let path = stored(path);
    let path = below(&path, root);
    if sample_detector::skip_detection(path) {
        return None;
    }
    let detection = sample_detector::detect(path);
    let kind = if detection.is_sample {
        "Sample file"
    } else if detection.is_trailer {
        "Trailer"
    } else if detection.is_extra {
        "Extra content"
    } else {
        return None;
    };
    Some(match detection.detected_folder {
        Some(folder) => format!("{kind} (in {folder} folder)"),
        None => format!("{kind} (detected from filename)"),
    })
}

/// `SampleDetector`'s verdict on a file inside the folder `root`.
pub(crate) fn sample_or_extra(path: &str, root: &str) -> bool {
    exclusion(path, root).is_some()
}

fn filter_extras_and_samples(files: Vec<SourceFile>, root: &str) -> Vec<SourceFile> {
    files
        .into_iter()
        .filter(|file| match exclusion(&file.path, root) {
            Some(reason) => {
                tracing::info!(
                    path = %file.path,
                    reason,
                    "Skipping extra/sample/trailer file during import"
                );
                false
            }
            None => true,
        })
        .collect()
}

/// `ImportCandidates.build/3`. The failure-time snapshot path has no download
/// target context in scope, so names parse untargeted, matching Elixir's
/// fallback when a download has no bound media item.
/// One candidate row and whether its content is worth probing.
fn candidate(file: &SourceFile, library_type: &str, root: &str) -> (Value, bool) {
    let parsed = mydia_release_parser::parse(&file.name);
    let skip_reason = if importable(file, library_type) {
        exclusion(&file.path, root)
    } else {
        Some("not_video_extension".to_owned())
    };
    // Elixir compares `candidate["size"] >= @probe_size_floor`, where a
    // nil size (an atom) sorts above numbers: an unknown size is probed.
    let probe = skip_reason.as_deref() == Some("not_video_extension")
        && file
            .size
            .is_none_or(|size| size >= content_probe::PROBE_SIZE_FLOOR);
    let row = json!({
        "path": file.path,
        "name": file.name,
        "size": file.size,
        "skip_reason": skip_reason,
        "parsed_season": parsed.season,
        "parsed_episode": parsed.primary_episode().or_else(|| {
            mydia_release_parser::series_pack::leading_episode(&file.name)
        }),
    });
    (row, probe)
}

/// The candidate rows of a fresh listing of the folder `root`, without
/// `ffprobe` verdicts (`ImportCandidates.build_candidates/3`): the caller
/// keeps the ones the failed import recorded.
#[must_use]
pub fn list_import_candidates(
    files: Vec<DownloadSourceFile>,
    library_type: &str,
    root: &str,
) -> Vec<Value> {
    files
        .into_iter()
        .map(|file| candidate(&SourceFile::from_hook(file), library_type, root).0)
        .collect()
}

pub(crate) async fn build_candidates(
    files: &[SourceFile],
    library_type: &str,
    root: &str,
) -> Value {
    let candidates: Vec<(String, bool, Value)> = files
        .iter()
        .map(|file| {
            let (row, probe) = candidate(file, library_type, root);
            (file.path.clone(), probe, row)
        })
        .collect();
    let probed: HashSet<String> = candidates
        .iter()
        .filter(|(_, probe, _)| *probe)
        .take(content_probe::PROBE_CAP)
        .map(|(path, _, _)| path.clone())
        .collect();
    let mut out = Vec::with_capacity(candidates.len());
    for (path, _probe, mut candidate) in candidates {
        if probed.contains(&path) {
            candidate["probe"] = content_probe::probe(&path).await;
        }
        out.push(candidate);
    }
    Value::Array(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(paths: &[&str]) -> Vec<SourceFile> {
        paths
            .iter()
            .map(|path| {
                SourceFile::from_hook(DownloadSourceFile {
                    path: (*path).to_owned(),
                    size: None,
                })
            })
            .collect()
    }

    #[test]
    fn the_download_root_is_the_save_path_or_the_shared_folder() {
        let pack = files(&["/dl/other/Pack/a.mkv", "/dl/other/Pack/Extras/b.mkv"]);
        assert_eq!(download_root(&pack, None), "/dl/other/Pack");
        assert_eq!(download_root(&pack, Some("/dl/other")), "/dl/other");
        // A save path the files are not in (a stale or unmapped one).
        assert_eq!(download_root(&pack, Some("/remote")), "/dl/other/Pack");
        let similar = files(&["/dl/Harbor/a.mkv", "/dl/Harbor Two/b.mkv"]);
        assert_eq!(download_root(&similar, None), "/dl");
        // The save path of a single file can be the file.
        let single = files(&["/dl/other/a.mkv"]);
        assert_eq!(download_root(&single, Some("/dl/other/a.mkv")), "/dl/other");
        assert_eq!(
            download_root(&files(&["/dl/Harbor/Sample/a.mkv"]), None),
            "/dl/Harbor"
        );
        assert_eq!(download_root(&[], None), "");
    }

    #[test]
    fn an_exclusion_names_the_folder_or_the_filename() {
        let reason = |path| exclusion(path, "/other");
        assert_eq!(reason("/other/Harbor.mkv"), None);
        assert_eq!(
            reason("/other/Samples/h.mkv").as_deref(),
            Some("Sample file (in Samples folder)")
        );
        assert_eq!(
            reason("/other/Harbor-TRAILER.mkv").as_deref(),
            Some("Trailer (detected from filename)")
        );
        assert_eq!(reason("/other/Samples/h.m2ts"), None);
    }
}

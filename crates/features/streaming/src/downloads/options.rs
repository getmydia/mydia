//! Download quality options (`DownloadService.calculate_quality_options/1`)
//! and the resolution table behind them.

use mydia_library::PlayableFile;
use serde::Serialize;
use utoipa::ToSchema;

use crate::entities::transcode_jobs;

/// The resolutions a download accepts, in the order the error text lists
/// them.
pub const RESOLUTIONS: [&str; 4] = ["original", "1080p", "720p", "480p"];

/// The transcoded rungs: `(resolution, height, label)`.
const RUNGS: [(&str, i64, &str); 3] = [
    ("1080p", 1080, "1080p (Full HD)"),
    ("720p", 720, "720p (HD)"),
    ("480p", 480, "480p (SD)"),
];

/// One quality a client can download, with the state of its job if there is
/// one.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct DownloadOption {
    /// `original`, `1080p`, `720p` or `480p`.
    pub resolution: String,
    /// Human-readable label.
    pub label: String,
    /// Estimated file size in bytes.
    pub estimated_size: i64,
    /// `pending`, `transcoding`, `ready`, `failed`, or null without a job.
    pub transcode_status: Option<String>,
    /// Transcode progress, 0.0 to 1.0.
    pub transcode_progress: Option<f64>,
    /// Actual file size in bytes once transcoded.
    pub actual_size: Option<i64>,
}

/// The output height of a transcoded resolution (`@resolution_presets`);
/// `None` for `original`, which transcodes nothing.
pub fn height_of(resolution: &str) -> Option<i64> {
    RUNGS
        .iter()
        .find(|(name, ..)| *name == resolution)
        .map(|(_, height, _)| *height)
}

/// `parse_resolution_height/1`: the source's height from its stored
/// resolution label, 1080 when unknown.
pub fn source_height(resolution: Option<&str>) -> i64 {
    match resolution {
        Some("4K" | "2160p") => 2160,
        Some("1080p") | None => 1080,
        Some("720p") => 720,
        Some("480p") => 480,
        Some(other) => dimensions_height(other).unwrap_or(1080),
    }
}

/// The height of the first `<digits>x<digits>` in `text`.
fn dimensions_height(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let at = (1..bytes.len().saturating_sub(1)).find(|&i| {
        bytes[i] == b'x' && bytes[i - 1].is_ascii_digit() && bytes[i + 1].is_ascii_digit()
    })?;
    let digits: String = text[at + 1..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// `estimate_file_size/3`: size scales with the square of the height ratio.
pub fn estimate_size(source_size: i64, source_height: i64, target_height: i64) -> i64 {
    if source_height > 0 && target_height > 0 {
        #[expect(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            reason = "an estimate: file sizes are far below 2^52 bytes"
        )]
        {
            let ratio = target_height as f64 / source_height as f64;
            (source_size as f64 * ratio * ratio).round() as i64
        }
    } else {
        source_size
    }
}

/// `Original`, then each of 1080p, 720p and 480p whose height is at most
/// the source's, with no job state.
pub fn options(file: &PlayableFile) -> Vec<DownloadOption> {
    options_with(file, &[])
}

/// [`options`] with the state of the file's existing download `jobs`.
pub fn options_with(file: &PlayableFile, jobs: &[transcode_jobs::Model]) -> Vec<DownloadOption> {
    let source_size = file.size.unwrap_or(0);
    let source = source_height(file.resolution.as_deref());
    let job_for = |resolution: &str| jobs.iter().rfind(|job| job.resolution == resolution);
    let option = |resolution: &str, label: &str, estimated_size: i64| {
        let job = job_for(resolution);
        DownloadOption {
            resolution: resolution.to_owned(),
            label: label.to_owned(),
            estimated_size,
            transcode_status: job.map(|j| j.status.clone()),
            transcode_progress: job.and_then(|j| j.progress.map(|p| p.0)),
            actual_size: job.and_then(|j| j.file_size),
        }
    };
    let mut options = vec![option("original", "Original", source_size)];
    options.extend(RUNGS.iter().filter(|(_, height, _)| *height <= source).map(
        |(resolution, height, label)| {
            option(
                resolution,
                label,
                estimate_size(source_size, source, *height),
            )
        },
    ));
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution_labels() {
        assert_eq!(source_height(None), 1080);
        assert_eq!(source_height(Some("4K")), 2160);
        assert_eq!(source_height(Some("720p")), 720);
        assert_eq!(source_height(Some("1920x1080")), 1080);
        assert_eq!(source_height(Some("a 1280x720 b")), 720);
        assert_eq!(source_height(Some("weird")), 1080);
        assert_eq!(source_height(Some("x")), 1080);
    }

    #[test]
    fn estimate_rounds_the_square() {
        assert_eq!(estimate_size(1000, 1080, 720), 444);
        assert_eq!(estimate_size(1000, 0, 720), 1000);
        assert_eq!(estimate_size(0, 1080, 720), 0);
    }
}

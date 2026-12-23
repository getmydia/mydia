//! The hover preview clip (`Mydia.Library.PreviewGenerator.generate/2` with
//! its defaults: five 2 s segments, skipping 5 % at each end, 640 px wide
//! H.264 CRF 23, no audio).

use std::path::Path;

use mydia_library::storage::redact_text;
use mydia_media::Tools;

use super::store::{Kind, Store};
use super::tools::{Args, GenError, duration, ffmpeg_to, format_time};

const SEGMENT_COUNT: usize = 5;
const SEGMENT_SECONDS: f64 = 2.0;
const SKIP_START_PERCENT: f64 = 0.05;
const SKIP_END_PERCENT: f64 = 0.05;
const WIDTH: u32 = 640;
const CRF: u32 = 23;

/// Generates and stores the preview clip of `input`; returns its checksum.
pub async fn generate(tools: &Tools, store: &Store, input: &str) -> Result<String, GenError> {
    let result = run(tools, store, input).await;
    if let Err(err) = &result {
        tracing::error!(
            "Failed to generate video preview: {}",
            redact_text(&err.to_string())
        );
    }
    result
}

async fn run(tools: &Tools, store: &Store, input: &str) -> Result<String, GenError> {
    let duration = duration(tools, input).await?;
    let starts = segment_starts(duration, SEGMENT_COUNT, SEGMENT_SECONDS)?;
    let temp = tempfile::Builder::new().prefix("preview_").tempdir()?;
    let mut segments = Vec::with_capacity(starts.len());
    for (index, start) in starts.iter().enumerate() {
        let out = temp.path().join(format!("segment_{index:03}.mp4"));
        extract_segment(tools, input, *start, &out).await?;
        segments.push(out);
    }
    let list = temp.path().join("segments.txt");
    let listing: Vec<String> = segments
        .iter()
        .map(|p| format!("file '{}'", p.display()))
        .collect();
    tokio::fs::write(&list, listing.join("\n")).await?;
    let preview = temp.path().join("preview.mp4");
    let concat = Args::new()
        .args(["-f", "concat", "-safe", "0", "-i"])
        .path(&list)
        .args(["-c", "copy", "-y"])
        .path(&preview);
    ffmpeg_to(tools, concat, &preview).await?;
    store.store_file(Kind::Preview, &preview).await
}

/// `calculate_segment_starts/5`.
pub fn segment_starts(duration: f64, count: usize, length: f64) -> Result<Vec<f64>, GenError> {
    let start = duration * SKIP_START_PERCENT;
    let end = duration - duration * SKIP_END_PERCENT;
    let effective = end - start;
    #[expect(clippy::cast_precision_loss, reason = "a small segment count")]
    let total = count as f64 * length;
    if effective < total {
        if effective < length {
            return Err(GenError::VideoTooShort);
        }
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "Elixir's trunc/1 of a positive ratio"
        )]
        let adjusted = ((effective / length).trunc() as usize).max(1);
        #[expect(clippy::cast_precision_loss, reason = "a small segment count")]
        let step = effective / adjusted as f64;
        #[expect(clippy::cast_precision_loss, reason = "a small segment index")]
        let starts = (0..adjusted).map(|i| start + i as f64 * step).collect();
        return Ok(starts);
    }
    #[expect(clippy::cast_precision_loss, reason = "a small segment count")]
    let step = (effective - length) / count.saturating_sub(1).max(1) as f64;
    #[expect(clippy::cast_precision_loss, reason = "a small segment index")]
    let starts: Vec<f64> = (0..count)
        .map(|i| start + i as f64 * step)
        .filter(|s| s + length <= end + 0.1)
        .collect();
    if starts.is_empty() {
        Err(GenError::NoSegmentsPossible)
    } else {
        Ok(starts)
    }
}

async fn extract_segment(
    tools: &Tools,
    input: &str,
    start: f64,
    output: &Path,
) -> Result<(), GenError> {
    let args = Args::new()
        .arg("-ss")
        .arg(format_time(start))
        .arg("-i")
        .arg(input)
        // Elixir's `to_string(2.0)`.
        .args(["-t", "2.0", "-vf"])
        .arg(format!("scale={WIDTH}:-2"))
        .args([
            "-c:v",
            "libx264",
            "-profile:v",
            "high",
            "-level",
            "4.2",
            "-crf",
        ])
        .arg(CRF.to_string())
        // Elixir passes `-vsync 2`, which ffmpeg 9 rejects; `-fps_mode vfr`
        // is the same mode (ffmpeg 5.1 and later).
        .args([
            "-preset",
            "fast",
            "-pix_fmt",
            "yuv420p",
            "-an",
            "-fps_mode",
            "vfr",
            "-y",
        ])
        .path(output);
    ffmpeg_to(tools, args, output).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_spread_or_shrink_to_fit() {
        let starts = segment_starts(100.0, 5, 2.0).unwrap_or_default();
        assert_eq!(starts.len(), 5);
        assert!((starts[0] - 5.0).abs() < 1e-9);
        assert!((starts[4] - 93.0).abs() < 1e-9);
        // 9 s usable: four segments 2.25 s apart.
        let starts = segment_starts(10.0, 5, 2.0).unwrap_or_default();
        assert_eq!(starts, vec![0.5, 2.75, 5.0, 7.25]);
        assert!(matches!(
            segment_starts(1.0, 5, 2.0),
            Err(GenError::VideoTooShort)
        ));
    }
}

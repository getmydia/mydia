//! The trickplay sprite sheet and its `WebVTT` cue file
//! (`Mydia.Library.SpriteGenerator.generate/2` with its defaults: 81 frames
//! of 160x90 in a 9-column grid, JPEG quality 3, skipping 2 % at each end).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use mydia_library::storage::redact_text;
use mydia_media::Tools;

use super::store::{Kind, Store};
use super::tools::{Args, GenError, duration, ffmpeg, ffmpeg_to, format_time, format_vtt_time};

const FRAME_COUNT: usize = 81;
const COLUMNS: usize = 9;
const THUMB_WIDTH: u32 = 160;
const THUMB_HEIGHT: u32 = 90;
const QUALITY: u32 = 3;
const SKIP_START_PERCENT: f64 = 0.02;
const SKIP_END_PERCENT: f64 = 0.02;

/// The stored sprite sheet and cue file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sprites {
    pub sprite_checksum: String,
    pub vtt_checksum: String,
    pub frame_count: usize,
}

/// Generates and stores the sprite sheet and cue file of `input`.
pub async fn generate(tools: &Tools, store: &Store, input: &str) -> Result<Sprites, GenError> {
    let result = run(tools, store, input).await;
    if let Err(err) = &result {
        tracing::error!(
            "Failed to generate sprite sheet: {}",
            redact_text(&err.to_string())
        );
    }
    result
}

async fn run(tools: &Tools, store: &Store, input: &str) -> Result<Sprites, GenError> {
    let duration = duration(tools, input).await?;
    let (timestamps, interval) = timestamps(duration, FRAME_COUNT)?;
    let temp = tempfile::Builder::new().prefix("sprite_").tempdir()?;
    let mut frames = Vec::with_capacity(timestamps.len());
    for (index, at) in timestamps.iter().enumerate() {
        let frame = temp.path().join(format!("frame_{index:05}.jpg"));
        extract_frame(tools, input, *at, &frame).await?;
        frames.push(frame);
    }
    let sprite = sprite_sheet(tools, &frames, temp.path()).await?;
    let sprite_checksum = store.store_file(Kind::Sprite, &sprite).await?;
    let vtt = vtt(&timestamps, interval, &sprite_checksum);
    let vtt_checksum = store.store(Kind::Vtt, vtt.as_bytes()).await?;
    Ok(Sprites {
        sprite_checksum,
        vtt_checksum,
        frame_count: timestamps.len(),
    })
}

/// `calculate_timestamps/4`: `frame_count` frames evenly spread over the
/// duration minus the skipped ends, and the interval between them.
pub fn timestamps(duration: f64, frame_count: usize) -> Result<(Vec<f64>, f64), GenError> {
    let start = duration * SKIP_START_PERCENT;
    let end = (duration - duration * SKIP_END_PERCENT).max(0.0);
    let effective = end - start;
    if effective <= 0.0 {
        return Err(GenError::VideoTooShort);
    }
    #[expect(clippy::cast_precision_loss, reason = "a small frame count")]
    let interval = effective / frame_count as f64;
    #[expect(clippy::cast_precision_loss, reason = "a small frame index")]
    let stamps: Vec<f64> = (0..frame_count)
        .map(|i| start + i as f64 * interval)
        .filter(|t| *t < end)
        .collect();
    if stamps.is_empty() {
        return Err(GenError::NoFramesToExtract);
    }
    Ok((stamps, interval))
}

async fn extract_frame(tools: &Tools, input: &str, at: f64, output: &Path) -> Result<(), GenError> {
    let args = Args::new()
        .arg("-ss")
        .arg(format_time(at))
        .arg("-i")
        .arg(input)
        .args(["-vframes", "1", "-vf"])
        .arg(format!(
            "scale={THUMB_WIDTH}:{THUMB_HEIGHT}:force_original_aspect_ratio=decrease,\
             pad={THUMB_WIDTH}:{THUMB_HEIGHT}:(ow-iw)/2:(oh-ih)/2"
        ))
        .arg("-y")
        .path(output);
    ffmpeg_to(tools, args, output).await
}

/// `create_sprite_sheet/4`: the frames concatenated into a video, then
/// tiled; when the concatenation fails, an `hstack`/`vstack` montage.
async fn sprite_sheet(tools: &Tools, frames: &[PathBuf], dir: &Path) -> Result<PathBuf, GenError> {
    let count = frames.len();
    let rows = count.div_ceil(COLUMNS);
    let output = dir.join("sprite.jpg");
    let concat = dir.join("concat.mp4");
    // Elixir's `1..(n - 1)` counts down for a single frame.
    let rest: Vec<usize> = if count >= 2 {
        (1..count).collect()
    } else {
        vec![1, 0]
    };
    let mut filter = String::from("[0:v]");
    for i in rest {
        let _ = write!(filter, "[{i}:v]");
    }
    let _ = write!(filter, "concat=n={count}:v=1[out]");
    let concat_args = inputs(frames)
        .arg("-filter_complex")
        .arg(filter)
        .args([
            "-map",
            "[out]",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-y",
        ])
        .path(&concat);
    if ffmpeg(tools, concat_args).await.is_err() {
        return montage(tools, frames, &output).await;
    }
    let tile = Args::new()
        .arg("-i")
        .path(&concat)
        .arg("-vf")
        .arg(format!("tile={COLUMNS}x{rows}"))
        .arg("-q:v")
        .arg(QUALITY.to_string())
        .arg("-y")
        .path(&output);
    ffmpeg_to(tools, tile, &output).await?;
    Ok(output)
}

/// `create_sprite_sheet_fallback/4`.
async fn montage(tools: &Tools, frames: &[PathBuf], output: &Path) -> Result<PathBuf, GenError> {
    let rows = frames.len().div_ceil(COLUMNS);
    let mut padded = frames.to_vec();
    if let Some(last) = frames.last() {
        padded.resize(rows * COLUMNS, last.clone());
    }
    let mut parts = Vec::with_capacity(rows + 1);
    for (row, chunk) in padded.chunks(COLUMNS).enumerate() {
        let mut part = String::new();
        for col in 0..chunk.len() {
            let _ = write!(part, "[{}:v]", row * COLUMNS + col);
        }
        let _ = write!(part, "hstack=inputs={}[row{row}]", chunk.len());
        parts.push(part);
    }
    let mut stack = String::new();
    for row in 0..rows {
        let _ = write!(stack, "[row{row}]");
    }
    let _ = write!(stack, "vstack=inputs={rows}[out]");
    parts.push(stack);
    let args = inputs(&padded)
        .arg("-filter_complex")
        .arg(parts.join(";"))
        .args(["-map", "[out]", "-q:v"])
        .arg(QUALITY.to_string())
        .arg("-y")
        .path(output);
    ffmpeg_to(tools, args, output).await?;
    Ok(output.to_owned())
}

fn inputs(frames: &[PathBuf]) -> Args {
    frames
        .iter()
        .fold(Args::new(), |args, frame| args.arg("-i").path(frame))
}

/// `generate_vtt/6`: one cue per frame pointing into the sprite sheet
/// (`<checksum>.jpg#xywh=x,y,w,h`), cues separated by a blank line.
pub fn vtt(timestamps: &[f64], interval: f64, sprite_checksum: &str) -> String {
    let cues: Vec<String> = timestamps
        .iter()
        .enumerate()
        .map(|(index, at)| {
            let x = u32::try_from(index % COLUMNS).unwrap_or(0) * THUMB_WIDTH;
            let y = u32::try_from(index / COLUMNS).unwrap_or(0) * THUMB_HEIGHT;
            format!(
                "{} --> {}\n{sprite_checksum}.jpg#xywh={x},{y},{THUMB_WIDTH},{THUMB_HEIGHT}\n",
                format_vtt_time(*at),
                format_vtt_time(at + interval)
            )
        })
        .collect();
    format!("WEBVTT\n\n{}", cues.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_skip_the_ends() {
        let (stamps, interval) = timestamps(100.0, 4).unwrap_or_default();
        assert!((interval - 24.0).abs() < 1e-9);
        assert_eq!(stamps, vec![2.0, 26.0, 50.0, 74.0]);
        assert!(matches!(timestamps(0.0, 81), Err(GenError::VideoTooShort)));
    }

    #[test]
    fn vtt_maps_cues_into_the_grid() {
        let stamps: Vec<f64> = (0..10).map(f64::from).collect();
        let vtt = vtt(&stamps, 1.0, "abc");
        assert!(vtt.starts_with(
            "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nabc.jpg#xywh=0,0,160,90\n\n\
             00:00:01.000 --> 00:00:02.000\nabc.jpg#xywh=160,0,160,90\n"
        ));
        assert!(vtt.ends_with("00:00:09.000 --> 00:00:10.000\nabc.jpg#xywh=0,90,160,90\n"));
    }
}

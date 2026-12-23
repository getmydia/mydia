//! The cover frame (`Mydia.Library.ThumbnailGenerator.generate_cover/2` with
//! its defaults: 20 % into the video, JPEG quality 2, 480 px wide).

use std::path::Path;

use mydia_library::storage::redact_text;
use mydia_media::Tools;

use super::store::{Kind, Store};
use super::tools::{Args, GenError, duration, ffmpeg_to, ffprobe, format_time};

const POSITION_PERCENT: f64 = 20.0;
const QUALITY: u32 = 2;
const WIDTH: u32 = 480;
/// Seek used when the duration cannot be read.
const FALLBACK_SEEK: f64 = 10.0;

/// Extracts the cover frame of `input`, stores it and returns its checksum.
pub async fn generate(tools: &Tools, store: &Store, input: &str) -> Result<String, GenError> {
    let result = run(tools, store, input).await;
    let shown = redact_text(input);
    match &result {
        Err(GenError::NoVideoStream) => {
            tracing::warn!("Cannot generate cover for {shown}: file has no valid video stream");
        }
        Err(GenError::CorruptedVideo) => {
            tracing::warn!(
                "Cannot generate cover for {shown}: video stream is corrupted or undecodable"
            );
        }
        Err(err) => {
            tracing::error!(
                "Failed to generate cover: {}",
                redact_text(&err.to_string())
            );
        }
        Ok(_) => {}
    }
    result
}

async fn run(tools: &Tools, store: &Store, input: &str) -> Result<String, GenError> {
    validate_video_stream(tools, input).await?;
    let seek = match duration(tools, input).await {
        Ok(d) => d * (POSITION_PERCENT / 100.0),
        Err(err) => {
            tracing::warn!(
                "Could not get video duration: {}, using 10s seek time",
                redact_text(&err.to_string())
            );
            FALLBACK_SEEK
        }
    };
    let temp = tempfile::Builder::new().prefix("thumbnail_").tempdir()?;
    let output = temp.path().join("thumbnail.jpg");
    if let Err(err) = extract(tools, input, &output, seek).await {
        return Err(classify(err));
    }
    store.store_file(Kind::Cover, &output).await
}

/// `validate_video_stream/1`: a file whose streams ffprobe lists without a
/// video one has no cover; an ffprobe failure still tries.
async fn validate_video_stream(tools: &Tools, input: &str) -> Result<(), GenError> {
    let probe = ffprobe(
        tools,
        Args::new()
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type",
                "-of",
                "csv=p=0",
            ])
            .arg(input),
    )
    .await;
    match probe {
        Ok(out) if !out.trim().contains("video") => Err(GenError::NoVideoStream),
        _ => Ok(()),
    }
}

/// The ffmpeg error texts Elixir turns into its own reasons.
fn classify(err: GenError) -> GenError {
    match err {
        GenError::Tool { output, .. }
            if output.contains("Cannot determine format of input stream") =>
        {
            GenError::CorruptedVideo
        }
        GenError::Tool { output, .. } if output.contains("does not contain any stream") => {
            GenError::NoVideoStream
        }
        other => other,
    }
}

/// `run_ffmpeg_thumbnail/5`: input seeking, then output seeking, then (when
/// the output seek was not 0) the first frame, then a forced pixel format.
async fn extract(tools: &Tools, input: &str, output: &Path, seek: f64) -> Result<(), GenError> {
    let probe = || Args::new().args(["-probesize", "50M", "-analyzeduration", "100M"]);
    let encode = |args: Args| {
        args.args(["-vframes", "1", "-q:v"])
            .arg(QUALITY.to_string())
            .arg("-vf")
            .arg(format!("scale={WIDTH}:-1"))
            .arg("-y")
            .path(output)
    };
    // Input seeking (-ss before -i): fast, fails on some files.
    let fast = encode(
        probe()
            .arg("-ss")
            .arg(format_time(seek))
            .arg("-i")
            .arg(input),
    );
    if ffmpeg_to(tools, fast, output).await.is_ok() {
        return Ok(());
    }
    // Output seeking: slower, handles problematic files better.
    let effective = if seek < 0.5 { 0.0 } else { seek };
    let slow = encode(
        probe()
            .arg("-i")
            .arg(input)
            .arg("-ss")
            .arg(format_time(effective)),
    );
    match ffmpeg_to(tools, slow, output).await {
        Ok(()) => return Ok(()),
        Err(err) if effective <= 0.0 => return Err(err),
        Err(_) => {}
    }
    // The first frame, ignoring decode errors.
    let lenient = || {
        probe()
            .args([
                "-fflags",
                "+genpts+igndts",
                "-err_detect",
                "ignore_err",
                "-i",
            ])
            .arg(input)
    };
    if ffmpeg_to(tools, encode(lenient()), output).await.is_ok() {
        return Ok(());
    }
    // Missing pixel format metadata: force yuvj420p.
    let forced = lenient()
        .args(["-vframes", "1", "-q:v"])
        .arg(QUALITY.to_string())
        .args(["-pix_fmt", "yuvj420p", "-vf"])
        .arg(format!("scale={WIDTH}:-1,format=yuvj420p"))
        .arg("-y")
        .path(output);
    ffmpeg_to(tools, forced, output).await
}

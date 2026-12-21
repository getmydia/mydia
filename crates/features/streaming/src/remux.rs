//! On-the-fly remux to fragmented MP4 (`Mydia.Streaming.FfmpegRemuxer`):
//! video is copied, audio is copied or encoded to AAC, and ffmpeg's stdout
//! is the response body.
//!
//! A task owns the ffmpeg process ([`mydia_media::ManagedChild`]) and feeds
//! the body through a channel, so the process dies as soon as the client
//! goes away (the body, hence the receiver, is dropped), when it produces
//! nothing for [`STALL_TIMEOUT`], or when the heartbeat says access is gone.

use std::ffi::OsString;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use mydia_library::files::PlayableFile;
use mydia_library::storage::redact_text;
use mydia_media::{ManagedChild, MediaError, Tool, Tools};
use tokio::io::AsyncReadExt as _;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_stream::wrappers::ReceiverStream;

/// How often a running remux reports activity (`@activity_interval_ms`).
pub const ACTIVITY_INTERVAL: Duration = Duration::from_secs(30);
/// No output for this long ends the remux.
pub const STALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Bytes read from ffmpeg at a time.
const CHUNK: usize = 64 * 1024;
/// Matches the HLS transcoder's audio budget.
const AUDIO_BITRATE: &str = "128k";

/// The heartbeat: called on the first chunk and then every
/// [`ACTIVITY_INTERVAL`]. `false` stops the remux and ends the response.
pub type Heartbeat = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

/// What watches a running remux.
#[derive(Clone)]
pub struct Watch {
    pub heartbeat: Option<Heartbeat>,
    pub activity_interval: Duration,
    pub stall_timeout: Duration,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            heartbeat: None,
            activity_interval: ACTIVITY_INTERVAL,
            stall_timeout: STALL_TIMEOUT,
        }
    }
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watch")
            .field("activity_interval", &self.activity_interval)
            .field("stall_timeout", &self.stall_timeout)
            .finish_non_exhaustive()
    }
}

/// The ffmpeg arguments (`build_ffmpeg_args/2`). `0:V:0` skips attached
/// pictures; both maps end in `?` so an index gone stale after a file
/// replacement degrades to a missing stream.
///
/// `duration` is the media's total length in seconds; it becomes `-t
/// <duration - seek>` so the fragmented MP4's `moov` carries the real
/// duration instead of leaving players with an unknown or growing one. A
/// non-positive duration emits no `-t`, as Elixir does.
pub fn args(
    input: &str,
    audio_index: Option<usize>,
    transcode_audio: bool,
    duration: Option<f64>,
    seek_seconds: Option<f64>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    if let Some(seek) = seek_seconds.filter(|seek| *seek > 0.0) {
        args.extend(["-ss".into(), seek.to_string().into()]);
    }
    args.extend(["-i".into(), input.into()]);
    if let Some(index) = audio_index {
        args.extend(["-map", "0:V:0?", "-map"].map(OsString::from));
        args.push(format!("0:{index}?").into());
    }
    if transcode_audio {
        args.extend(
            [
                "-c:v",
                "copy",
                "-c:a",
                "aac",
                "-b:a",
                AUDIO_BITRATE,
                "-ac",
                "2",
            ]
            .map(OsString::from),
        );
    } else {
        args.extend(["-c", "copy"].map(OsString::from));
    }
    if let Some(duration) = duration.filter(|duration| *duration > 0.0) {
        let effective = match seek_seconds.filter(|seek| *seek > 0.0) {
            Some(seek) => (duration - seek).max(0.0),
            None => duration,
        };
        args.extend(["-t".into(), duration_arg(effective).into()]);
    }
    args.extend(
        [
            "-movflags",
            "+frag_keyframe+empty_moov+default_base_moof",
            "-f",
            "mp4",
            "-loglevel",
            "error",
            "pipe:1",
        ]
        .map(OsString::from),
    );
    args
}

/// Elixir's `to_string/1` of the effective duration: a float keeps its
/// decimal (`300.0`, `180.5`), except `max(0, duration - seek)` which yields
/// the integer `0`.
fn duration_arg(seconds: f64) -> String {
    if seconds == 0.0 {
        return "0".to_owned();
    }
    let text = seconds.to_string();
    if text.contains(['.', 'e', 'E']) {
        text
    } else {
        format!("{text}.0")
    }
}

/// The duration for a remux (`StreamController.get_duration_for_remux/2`):
/// the file's metadata duration when positive, else a fresh ffprobe of the
/// input. `None` leaves `-t` off.
pub async fn duration_for_remux(tools: &Tools, file: &PlayableFile, input: &str) -> Option<f64> {
    if let Some(duration) = file.duration.filter(|duration| *duration > 0.0) {
        return Some(duration);
    }
    match crate::thumbnail_generation::tools::duration(tools, input).await {
        Ok(duration) if duration > 0.0 => {
            tracing::info!(duration, "probed fresh remux duration");
            Some(duration)
        }
        Ok(_) => None,
        Err(error) => {
            tracing::debug!(
                error = %redact_text(&error.to_string()),
                "could not probe remux duration"
            );
            None
        }
    }
}

/// Remuxes `file` to fragmented MP4 with no watcher.
/// `audio_index` is `hls::audio::select`'s answer; `transcode_audio`
/// encodes it to stereo AAC instead of copying (the device-profile decision
/// is [`compat::remux_audio_needs_encode`]).
pub fn stream(
    tools: &Tools,
    file: &PlayableFile,
    input: &str,
    audio_index: Option<usize>,
    transcode_audio: bool,
    duration: Option<f64>,
) -> Result<Body, MediaError> {
    stream_watched(
        tools,
        file,
        input,
        audio_index,
        transcode_audio,
        duration,
        Watch::default(),
    )
}

/// [`stream`] with a heartbeat and timings. `input` is the local path or a
/// presigned URL (`Storage.input/1`). Dropping the body kills ffmpeg.
pub fn stream_watched(
    tools: &Tools,
    file: &PlayableFile,
    input: &str,
    audio_index: Option<usize>,
    transcode_audio: bool,
    duration: Option<f64>,
    watch: Watch,
) -> Result<Body, MediaError> {
    let mut child = tools.spawn(
        Tool::Ffmpeg,
        &args(input, audio_index, transcode_audio, duration, None),
    )?;
    let stdout = child
        .stdout()
        .ok_or_else(|| MediaError::Io(io::Error::other("ffmpeg has no stdout pipe")))?;
    tracing::info!(
        file_id = %file.id,
        input = %redact_text(input),
        ?audio_index,
        transcode_audio,
        "starting fMP4 remux"
    );
    let (tx, rx) = mpsc::channel(4);
    tokio::spawn(pump(child, stdout, tx, watch));
    Ok(Body::from_stream(ReceiverStream::new(rx)))
}

type Chunk = Result<Bytes, io::Error>;

async fn pump(
    mut child: ManagedChild,
    mut stdout: tokio::process::ChildStdout,
    tx: mpsc::Sender<Chunk>,
    watch: Watch,
) {
    let mut last_beat: Option<Instant> = None;
    let mut buf = vec![0u8; CHUNK];
    loop {
        let read = tokio::select! {
            () = tx.closed() => {
                tracing::debug!("client disconnected during fMP4 streaming");
                break;
            }
            read = tokio::time::timeout(watch.stall_timeout, stdout.read(&mut buf)) => read,
        };
        let n = match read {
            Err(_) => {
                tracing::warn!("fMP4 remux timeout: no data for {:?}", watch.stall_timeout);
                break;
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, "reading remux output failed");
                break;
            }
            Ok(Ok(0)) => {
                finish(&mut child).await;
                return;
            }
            Ok(Ok(n)) => n,
        };
        let due = last_beat.is_none_or(|at| at.elapsed() >= watch.activity_interval);
        if due {
            last_beat = Some(Instant::now());
            if let Some(beat) = &watch.heartbeat {
                let keep = tokio::select! {
                    () = tx.closed() => false,
                    keep = beat() => keep,
                };
                if !keep {
                    tracing::info!("fMP4 remux halted by its heartbeat");
                    break;
                }
            }
        }
        if tx
            .send(Ok(Bytes::copy_from_slice(&buf[..n])))
            .await
            .is_err()
        {
            break;
        }
    }
    // Abnormal end: kill and reap, so no process or zombie outlives it.
    let _ = child.wait_with_timeout(Duration::ZERO).await;
}

/// Output ended: ffmpeg is exiting. A failure other than SIGPIPE is logged.
async fn finish(child: &mut ManagedChild) {
    match child.wait_with_timeout(Duration::from_secs(5)).await {
        Ok(status) if status.success() => tracing::debug!("fMP4 remux completed"),
        Ok(status) => {
            let tail: Vec<String> = child.stderr_tail().iter().map(|l| redact_text(l)).collect();
            tracing::warn!(%status, stderr = ?tail, "ffmpeg remux exited with an error");
        }
        Err(error) => tracing::warn!(%error, "ffmpeg remux did not exit"),
    }
}

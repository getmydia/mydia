//! Test media synthesis (feature `test-support`), adapted from the old Rust
//! server's `tests/support/mod.rs`.

#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "test support: failing to synthesize media must fail the test"
)]

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Tools;

/// What to synthesize.
#[derive(Debug, Clone)]
pub struct Synth<'a> {
    pub seconds: u32,
    pub width: u32,
    pub height: u32,
    /// File extension and container: `mkv`, `mp4`, ...
    pub container: &'a str,
    /// `libx264` or `libx265`.
    pub video: &'a str,
    /// `aac`, `ac3`, or `None` for no audio track.
    pub audio: Option<&'a str>,
    /// SRT text for an embedded subtitle track.
    pub subtitle_srt: Option<&'a str>,
    /// 10-bit BT.2020 with the PQ transfer.
    pub hdr10: bool,
}

impl Default for Synth<'_> {
    /// A 2 s 1280x720 H.264/AAC mkv.
    fn default() -> Self {
        Self {
            seconds: 2,
            width: 1280,
            height: 720,
            container: "mkv",
            video: "libx264",
            audio: Some("aac"),
            subtitle_srt: None,
            hdr10: false,
        }
    }
}

/// Writes `<dir>/<name>.<container>` with ffmpeg's `testsrc` and `sine`
/// sources and returns its path. Panics when ffmpeg fails: a test asking for
/// media must not silently get none.
pub fn video(dir: &Path, name: &str, synth: &Synth<'_>) -> PathBuf {
    let path = dir.join(format!("{name}.{}", synth.container));
    let seconds = synth.seconds;
    let mut args: Vec<String> = vec!["-v".into(), "error".into(), "-y".into()];
    args.extend([
        "-f".into(),
        "lavfi".into(),
        "-i".into(),
        format!(
            "testsrc=size={}x{}:rate=24:duration={seconds}",
            synth.width, synth.height
        ),
    ]);
    if synth.audio.is_some() {
        args.extend([
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            format!("sine=frequency=440:duration={seconds}"),
        ]);
    }
    if let Some(srt) = synth.subtitle_srt {
        let srt_path = dir.join(format!("{name}.synth.srt"));
        std::fs::write(&srt_path, srt).expect("write synthetic srt");
        args.extend(["-i".into(), srt_path.display().to_string()]);
    }
    args.extend(["-map".into(), "0:v".into()]);
    let mut next_input = 1;
    if synth.audio.is_some() {
        args.extend(["-map".into(), format!("{next_input}:a")]);
        next_input += 1;
    }
    if synth.subtitle_srt.is_some() {
        args.extend(["-map".into(), format!("{next_input}:s")]);
    }
    args.extend(["-c:v".into(), synth.video.into()]);
    if synth.hdr10 && synth.video == "libx265" {
        // libx265 drops the transfer from its VUI when the generic color
        // flags are given (ffprobe then reports none): tag the bitstream.
        args.extend([
            "-pix_fmt".into(),
            "yuv420p10le".into(),
            "-x265-params".into(),
            "log-level=error:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc".into(),
        ]);
    } else if synth.hdr10 {
        args.extend([
            "-pix_fmt".into(),
            "yuv420p10le".into(),
            "-color_primaries".into(),
            "bt2020".into(),
            "-color_trc".into(),
            "smpte2084".into(),
            "-colorspace".into(),
            "bt2020nc".into(),
        ]);
    } else {
        args.extend(["-pix_fmt".into(), "yuv420p".into()]);
    }
    if let Some(audio) = synth.audio {
        args.extend(["-c:a".into(), audio.into()]);
    }
    if synth.subtitle_srt.is_some() {
        let codec = if synth.container == "mkv" {
            "srt"
        } else {
            "mov_text"
        };
        args.extend(["-c:s".into(), codec.into()]);
    }
    args.push(path.display().to_string());

    let output = Command::new("ffmpeg")
        .args(&args)
        .output()
        .expect("ffmpeg must be on PATH to synthesize test media");
    assert!(
        output.status.success(),
        "ffmpeg failed to synthesize {}: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    path
}

/// The tools, or `None` when ffmpeg is absent (the test returns early).
/// `MYDIA_REQUIRE_FFMPEG=1` makes absence a panic instead.
pub fn require_ffmpeg() -> Option<Tools> {
    match Tools::from_env() {
        Ok(tools) => Some(tools),
        Err(e) => {
            assert!(
                std::env::var("MYDIA_REQUIRE_FFMPEG").as_deref() != Ok("1"),
                "MYDIA_REQUIRE_FFMPEG=1 but {e}"
            );
            None
        }
    }
}

/// The pids of live (not zombie) processes whose command line contains
/// `needle` (arguments joined with spaces), on every OS.
#[must_use]
pub fn live_pids(needle: &str) -> Vec<u32> {
    use sysinfo::{ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};
    let mut system = System::new().expect("read the process table");
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    system
        .processes()
        .iter()
        // Linux lists each thread as a process too: keep the processes.
        .filter(|(_, process)| {
            process.thread_kind().is_none() && process.status() != ProcessStatus::Zombie
        })
        .filter(|(_, process)| {
            let cmd: Vec<String> = process
                .cmd()
                .iter()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            cmd.join(" ").contains(needle)
        })
        .map(|(pid, _)| pid.as_u32())
        .collect()
}

/// Whether the process `pid` is running (not exited, not a zombie).
#[must_use]
pub fn process_alive(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};
    let mut system = System::new().expect("read the process table");
    let pid = Pid::from_u32(pid);
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    system
        .process(pid)
        .is_some_and(|process| process.status() != ProcessStatus::Zombie)
}

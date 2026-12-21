//! Hardware acceleration (`Mydia.Streaming.HardwareAccel` and its
//! `Capabilities` and `Probe`): what the host's video hardware can do,
//! probed once at boot, and a ration of hardware encode slots.
//!
//! Software is the normal state: no probe, `HWACCEL=off`, no render node,
//! or a device whose test encode fails all give [`HwCaps::software`] with
//! the reason, and every caller then encodes in software.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use mydia_config::{Config, ConfigHandle};
use mydia_events::EventBus;
use mydia_events::tools::MediaToolsChanged;
use serde_json::Value;
use tokio::process::Command;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;

use crate::compat::Tonemap;
use crate::hls::tonemap;
use crate::settings;

/// Concurrent hardware encodes. Household scale, deliberately not
/// configurable (`@default_cap`).
pub const LEASE_CAP: usize = 3;

/// Failures of one source codec before it drops out of the decode list
/// (`@default_demote_after`).
pub const DEMOTE_AFTER: u32 = 3;

/// Per-command budget of the probe (`Probe` `@probe_timeout_ms`).
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a caller waits for the boot probe before taking the software
/// answer (`@call_timeout`).
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

const DEVICE_DIR: &str = "/dev/dri";

/// A codec the hardware may decode or encode (`Capabilities.codec`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
    Vp9,
    Vp8,
    Mpeg2Video,
    Vc1,
}

impl Codec {
    /// `Capabilities.codec_atom/1`: an ffprobe codec name, case-insensitive,
    /// from a closed table. Anything else (a display name such as
    /// `H.264 (High)` included) is never a hardware codec.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name.to_lowercase().as_str() {
            "h264" => Self::H264,
            "hevc" | "h265" => Self::Hevc,
            "av1" => Self::Av1,
            "vp9" => Self::Vp9,
            "vp8" => Self::Vp8,
            "mpeg2video" => Self::Mpeg2Video,
            "vc1" => Self::Vc1,
            _ => return None,
        })
    }
}

/// The hardware backend in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Vaapi,
}

/// What the host's hardware can do (`Capabilities`). `backend: None` is the
/// software answer, with `reason` saying why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HwCaps {
    pub backend: Option<Backend>,
    pub device: Option<String>,
    pub encoders: Vec<Codec>,
    pub decode_profiles: Vec<Codec>,
    pub reason: Option<String>,
}

impl HwCaps {
    /// "Encode in software", carrying why.
    pub fn software(reason: impl Into<String>) -> Self {
        Self {
            backend: None,
            device: None,
            encoders: Vec::new(),
            decode_profiles: Vec::new(),
            reason: Some(reason.into()),
        }
    }

    pub fn accelerated(&self) -> bool {
        self.backend.is_some()
    }

    /// Whether the device decodes `codec` (an ffprobe name) in hardware.
    pub fn can_decode(&self, codec: Option<&str>) -> bool {
        self.member(&self.decode_profiles, codec)
    }

    pub fn can_encode(&self, codec: Codec) -> bool {
        self.backend.is_some() && self.encoders.contains(&codec)
    }

    fn member(&self, list: &[Codec], codec: Option<&str>) -> bool {
        self.backend.is_some()
            && codec
                .and_then(Codec::from_name)
                .is_some_and(|c| list.contains(&c))
    }
}

/// Why a probe command failed (`BoundedCommand.error`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    /// Non-zero exit, with stdout and stderr merged.
    Exit {
        code: Option<i32>,
        output: String,
    },
    Timeout,
    NotFound,
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exit { code, output } => write!(f, "exit {code:?}: {}", output.trim()),
            Self::Timeout => f.write_str("timeout"),
            Self::NotFound => f.write_str("not_found"),
        }
    }
}

/// Runs the probe's external commands (`vainfo`, `ffmpeg`) and sees the
/// render nodes. [`SystemRunner`] is the real one; tests inject a fake.
#[async_trait::async_trait]
pub trait CommandRunner: Send + Sync {
    /// Runs `program` (resolved through `mydia_media::find_tool` by
    /// [`SystemRunner`]) to completion within `timeout`, killing it past
    /// that. Output is stdout then stderr.
    async fn run(
        &self,
        program: &str,
        args: &[String],
        timeout: Duration,
    ) -> Result<String, RunError>;

    /// `/dev/dri/renderD*`, sorted.
    fn render_nodes(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(DEVICE_DIR) else {
            return Vec::new();
        };
        let mut nodes: Vec<String> = entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("renderD"))
            .map(|e| e.path().to_string_lossy().into_owned())
            .collect();
        nodes.sort();
        nodes
    }

    fn exists(&self, path: &str) -> bool {
        Path::new(path).exists()
    }
}

/// Spawns the real processes (`Mydia.BoundedCommand`).
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRunner;

#[async_trait::async_trait]
impl CommandRunner for SystemRunner {
    async fn run(
        &self,
        program: &str,
        args: &[String],
        timeout: Duration,
    ) -> Result<String, RunError> {
        // Resolve media tools (and anything else the lookup knows) through the
        // configured/provisioned/PATH order; an unknown program falls back to
        // the literal name so the OS reports it as not found.
        let mut command = match mydia_media::find_tool(program) {
            Some(path) => Command::new(path),
            None => Command::new(program),
        };
        let child = command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => RunError::NotFound,
                _ => RunError::Exit {
                    code: None,
                    output: e.to_string(),
                },
            })?;
        // Dropping the future on timeout drops the child, which kills it.
        let output = tokio::time::timeout(timeout, child.wait_with_output())
            .await
            .map_err(|_| RunError::Timeout)?
            .map_err(|e| RunError::Exit {
                code: None,
                output: e.to_string(),
            })?;
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        if output.status.success() {
            Ok(text)
        } else {
            Err(RunError::Exit {
                code: output.status.code(),
                output: text,
            })
        }
    }
}

/// `streaming.hwaccel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Auto,
    Off,
    Vaapi,
}

/// What the probe reads from the configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeConfig {
    pub mode: Mode,
    pub device: Option<String>,
}

impl ProbeConfig {
    /// `streaming.hwaccel` and `streaming.hwaccel_device`. The mode is read
    /// trimmed and case-insensitively, as `Loader.parse_hwaccel/1` does
    /// (`HWACCEL=OFF` is off); anything else is `auto`.
    pub fn from_config(config: &Config) -> Self {
        let raw = config.resolve_def(&settings::HWACCEL).value;
        let mode = match raw
            .as_ref()
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("off") => Mode::Off,
            Some("vaapi") => Mode::Vaapi,
            _ => Mode::Auto,
        };
        let device = match config.typed(&settings::HWACCEL_DEVICE) {
            Some(Value::String(s)) if !s.is_empty() => Some(s),
            _ => None,
        };
        Self { mode, device }
    }
}

/// `Probe.run/1`: render node, `vainfo` matrix, then one real test encode.
/// `Mode::Off` runs nothing.
pub async fn probe(runner: &dyn CommandRunner, config: &ProbeConfig) -> HwCaps {
    if config.mode == Mode::Off {
        return HwCaps::software("disabled by HWACCEL=off");
    }
    let devices = match &config.device {
        None => runner.render_nodes(),
        Some(device) if runner.exists(device) => vec![device.clone()],
        Some(_) => Vec::new(),
    };
    if devices.is_empty() {
        return HwCaps::software(match &config.device {
            None => "no render node present under /dev/dri".to_owned(),
            Some(device) => format!("requested device {device} does not exist"),
        });
    }
    let mut failures = Vec::new();
    for device in devices {
        match probe_device(runner, &device).await {
            Ok(mut caps) => {
                if config.mode == Mode::Vaapi {
                    caps.reason = Some("selected by HWACCEL=vaapi".to_owned());
                }
                return caps;
            }
            Err(reason) => failures.push(format!("{device}: {reason}")),
        }
    }
    let reason = failures.join("; ");
    tracing::warn!("No usable VAAPI device: {reason}");
    HwCaps::software(reason)
}

async fn probe_device(runner: &dyn CommandRunner, device: &str) -> Result<HwCaps, String> {
    let matrix = vainfo(runner, device).await?;
    test_encode(runner, device).await?;
    Ok(HwCaps {
        backend: Some(Backend::Vaapi),
        device: Some(device.to_owned()),
        encoders: matrix.encoders,
        decode_profiles: matrix.decode_profiles,
        reason: None,
    })
}

/// The codec matrix `vainfo` reports.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VaMatrix {
    pub decode_profiles: Vec<Codec>,
    pub encoders: Vec<Codec>,
}

/// `Probe.parse_vainfo/1`: `VAEntrypointVLD` is decode,
/// `VAEntrypointEncSlice(LP)` encode.
pub fn parse_vainfo(output: &str) -> VaMatrix {
    let lines: Vec<&str> = output.split('\n').collect();
    VaMatrix {
        decode_profiles: codecs_for(&lines, |l| l.ends_with("VAEntrypointVLD")),
        encoders: codecs_for(&lines, |l| {
            l.ends_with("VAEntrypointEncSlice") || l.ends_with("VAEntrypointEncSliceLP")
        }),
    }
}

const PROFILE_PATTERNS: &[(&str, Codec)] = &[
    ("VAProfileH264", Codec::H264),
    ("VAProfileHEVC", Codec::Hevc),
    ("VAProfileAV1", Codec::Av1),
    ("VAProfileVP9", Codec::Vp9),
    ("VAProfileVP8", Codec::Vp8),
    ("VAProfileMPEG2", Codec::Mpeg2Video),
    ("VAProfileVC1", Codec::Vc1),
];

fn codecs_for(lines: &[&str], entrypoint: impl Fn(&str) -> bool) -> Vec<Codec> {
    let mut codecs = Vec::new();
    for line in lines.iter().filter(|l| entrypoint(l.trim_end())) {
        for &(pattern, codec) in PROFILE_PATTERNS {
            if line.contains(pattern) && !codecs.contains(&codec) {
                codecs.push(codec);
            }
        }
    }
    codecs
}

async fn vainfo(runner: &dyn CommandRunner, device: &str) -> Result<VaMatrix, String> {
    let args = ["--display", "drm", "--device", device].map(str::to_owned);
    match runner.run("vainfo", &args, PROBE_TIMEOUT).await {
        Ok(output) => {
            let matrix = parse_vainfo(&output);
            if matrix.encoders.is_empty() {
                Err(format!("vainfo reported no encoders on {device}"))
            } else {
                Ok(matrix)
            }
        }
        Err(RunError::Exit { output, .. }) => {
            Err(format!("vainfo failed on {device}: {}", output.trim()))
        }
        Err(RunError::Timeout) => Err(format!(
            "vainfo did not finish within {}ms on {device}",
            PROBE_TIMEOUT.as_millis()
        )),
        Err(RunError::NotFound) => Err("vainfo is not installed".to_owned()),
    }
}

/// One second of generated video through the hybrid path: device creation,
/// filter device and encoder in one go.
async fn test_encode(runner: &dyn CommandRunner, device: &str) -> Result<(), String> {
    let args: Vec<String> = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-init_hw_device",
        &format!("vaapi=hw:{device}"),
        "-filter_hw_device",
        "hw",
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=320x240:duration=1:rate=15",
        "-vf",
        "format=nv12,hwupload",
        "-c:v",
        "h264_vaapi",
        "-f",
        "null",
        "-",
    ]
    .map(str::to_owned)
    .to_vec();
    match runner.run("ffmpeg", &args, PROBE_TIMEOUT).await {
        Ok(_) => Ok(()),
        Err(RunError::Exit { output, .. }) => Err(output.trim().to_owned()),
        Err(RunError::Timeout) => Err(format!(
            "ffmpeg test encode did not finish within {}ms",
            PROBE_TIMEOUT.as_millis()
        )),
        Err(RunError::NotFound) => Err("ffmpeg is not installed".to_owned()),
    }
}

/// Who asks for a hardware slot. Background work is refused one slot early
/// so a playback start never waits behind a batch transcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    Playback,
    Background,
}

impl Priority {
    fn limit(self) -> usize {
        match self {
            Self::Playback => LEASE_CAP,
            Self::Background => LEASE_CAP.saturating_sub(1),
        }
    }
}

#[derive(Debug)]
struct State {
    /// `None` until the probe finishes.
    caps: Option<HwCaps>,
    leases: usize,
    failures: HashMap<Codec, u32>,
}

#[derive(Debug)]
struct Inner {
    state: Mutex<State>,
    /// `false` while a probe is in flight; `true` once it finished.
    probed: watch::Sender<bool>,
    started: std::sync::atomic::AtomicBool,
    /// Serializes probes: a re-probe waits for the one in flight.
    probing: tokio::sync::Mutex<()>,
}

/// The hardware probe result and the slot ration, registered in `Services`
/// by the slice. `spawn_probe` runs the probe at boot and [`spawn_tool_watcher`]
/// re-runs it when media tools become available; until the first probe is
/// called the answer is software.
#[derive(Debug, Clone)]
pub struct HwAccel {
    inner: Arc<Inner>,
}

impl Default for HwAccel {
    fn default() -> Self {
        Self::new()
    }
}

impl HwAccel {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    caps: None,
                    leases: 0,
                    failures: HashMap::new(),
                }),
                probed: watch::channel(false).0,
                started: std::sync::atomic::AtomicBool::new(false),
                probing: tokio::sync::Mutex::new(()),
            }),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Probes the hardware, then the tonemap filters (always, as Elixir's
    /// `handle_continue(:probe)`; the VAAPI tonemap test only with a VAAPI
    /// device), stores the tonemap answer with `Tonemap::set_current`, and
    /// releases every waiting caller. A later call (a tool-change re-probe)
    /// runs again once any probe in flight finishes, replacing the answer.
    pub async fn probe(&self, runner: &dyn CommandRunner, config: &ProbeConfig) {
        let _probe = self.inner.probing.lock().await;
        self.inner
            .started
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.inner.probed.send_replace(false);
        let caps = probe(runner, config).await;
        if caps.accelerated() {
            tracing::info!(
                "Hardware transcoding enabled: vaapi on {}, decodes {:?}, encodes {:?}",
                caps.device.as_deref().unwrap_or(""),
                caps.decode_profiles,
                caps.encoders
            );
        } else {
            tracing::info!(
                "Hardware transcoding unavailable: {}. Encoding in software.",
                caps.reason.as_deref().unwrap_or("")
            );
        }
        let tonemap = tonemap::probe(runner, caps.device.as_deref(), caps.accelerated()).await;
        Tonemap::set_current(tonemap);
        tracing::info!(
            "Tonemapping: zscale {}, libplacebo {}, vaapi {}",
            tonemap.zscale,
            tonemap.libplacebo,
            tonemap.vaapi
        );
        {
            let mut state = self.state();
            state.caps = Some(caps);
            state.failures.clear();
        }
        self.inner.probed.send_replace(true);
    }

    /// Spawns [`probe`](Self::probe) with the real runner.
    pub fn spawn_probe(&self, config: ProbeConfig) {
        let this = self.clone();
        tokio::spawn(async move { this.probe(&SystemRunner, &config).await });
    }

    /// The probe result. Waits for a probe in progress (up to 30 s); with
    /// no probe started, or past the wait, the software answer.
    pub async fn capabilities(&self) -> HwCaps {
        let fallback = || HwCaps::software("hardware acceleration probe is not running");
        if !self.wait_probed().await {
            return fallback();
        }
        self.state().caps.clone().unwrap_or_else(fallback)
    }

    async fn wait_probed(&self) -> bool {
        if !self.inner.started.load(std::sync::atomic::Ordering::SeqCst) {
            return false;
        }
        let mut rx = self.inner.probed.subscribe();
        tokio::time::timeout(CALL_TIMEOUT, rx.wait_for(|done| *done))
            .await
            .is_ok_and(|r| r.is_ok())
    }

    /// Claims a hardware slot: at most [`LEASE_CAP`] at once, background
    /// work one fewer. `None` means "encode in software", never an error:
    /// no probe, no device, or no free slot. The slot is freed when the
    /// [`Lease`] drops.
    pub async fn lease(&self, priority: Priority) -> Option<Lease> {
        if !self.wait_probed().await {
            return None;
        }
        let mut state = self.state();
        if !state.caps.as_ref().is_some_and(HwCaps::accelerated) || state.leases >= priority.limit()
        {
            return None;
        }
        state.leases += 1;
        Some(Lease {
            owner: self.clone(),
            priority,
        })
    }

    /// Records that a hardware encode failed for `source_codec` (an ffprobe
    /// name). After [`DEMOTE_AFTER`] failures the codec leaves the decode
    /// list, so its sources move to the hybrid tier. Per codec, never the
    /// whole device. Unknown codecs are ignored.
    pub fn report_failure(&self, source_codec: Option<&str>) {
        let Some(codec) = source_codec.and_then(Codec::from_name) else {
            return;
        };
        let mut state = self.state();
        let count = {
            let count = state.failures.entry(codec).or_insert(0);
            *count += 1;
            *count
        };
        if count >= DEMOTE_AFTER
            && let Some(caps) = state.caps.as_mut()
            && caps.decode_profiles.contains(&codec)
        {
            tracing::warn!(
                "Hardware decode of {codec:?} failed {count} times; dropping it to the hybrid tier"
            );
            caps.decode_profiles.retain(|c| *c != codec);
        }
    }

    /// Slots in use.
    pub fn leases_in_use(&self) -> usize {
        self.state().leases
    }
}

/// Re-runs the probe whenever the media tools change (`MediaToolsChanged`:
/// a provisioning run installed tools, or the configuration reloaded its
/// lookup), with the current configuration. A burst of changes is one probe.
pub fn spawn_tool_watcher(
    events: &EventBus,
    config: ConfigHandle,
    hwaccel: HwAccel,
    runner: Arc<dyn CommandRunner>,
) {
    let mut changes = events.subscribe::<MediaToolsChanged>();
    tokio::spawn(async move {
        loop {
            match changes.recv().await {
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            }
            while changes.try_recv().is_ok() {}
            let probe_config = ProbeConfig::from_config(&config.current());
            hwaccel.probe(runner.as_ref(), &probe_config).await;
        }
    });
}

/// A claimed hardware slot, released on drop.
#[derive(Debug)]
pub struct Lease {
    owner: HwAccel,
    priority: Priority,
}

impl Lease {
    pub fn priority(&self) -> Priority {
        self.priority
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self.owner.state();
        state.leases = state.leases.saturating_sub(1);
    }
}

//! `HwAccel` (`Mydia.Streaming.HardwareAccel`, its `Probe` and
//! `Tonemap.Probe`) over a fake command runner: no GPU, vainfo or ffmpeg.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_db::harness::TestDb;
use mydia_events::EventBus;
use mydia_events::tools::MediaToolsChanged;
use mydia_streaming::compat::Tonemap;
use mydia_streaming::hls::hwaccel::{
    Backend, Codec, CommandRunner, HwAccel, HwCaps, Mode, Priority, ProbeConfig, RunError,
    parse_vainfo, spawn_tool_watcher,
};
use mydia_streaming::hls::tonemap::{Filters, parse_filters};

/// An Intel iHD-shaped `vainfo` excerpt: decodes H.264, HEVC and AV1,
/// encodes H.264 (low power) and HEVC.
const VAINFO: &str = "\
vainfo: VA-API version: 1.22 (libva 2.22.0)
vainfo: Driver version: Intel iHD driver for Intel(R) Gen Graphics - 25.4.6
vainfo: Supported profile and entrypoints
      VAProfileNone                   :\tVAEntrypointVideoProc
      VAProfileH264Main               :\tVAEntrypointVLD
      VAProfileH264Main               :\tVAEntrypointEncSliceLP
      VAProfileH264High               :\tVAEntrypointVLD
      VAProfileHEVCMain               :\tVAEntrypointVLD
      VAProfileHEVCMain               :\tVAEntrypointEncSlice
      VAProfileHEVCMain10             :\tVAEntrypointVLD
      VAProfileAV1Profile0            :\tVAEntrypointVLD
";

const FILTERS: &str = "\
Filters:
  T.. = Timeline support
 ... zscale            V->V       Apply resizing, colorspace and bit depth conversion.
 ..C tonemap           V->V       Conversion to/from different dynamic ranges.
 ... libplacebo        N->V       Apply various GPU filters from libplacebo
 ... tonemap_vaapi     V->V       VAAPI VPP for tone-mapping
";

/// Probing writes the process-wide [`Tonemap`], so tests that probe (or read
/// it after probing) run one at a time.
static PROBE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Default)]
struct Fake {
    nodes: Vec<String>,
    vainfo: Option<Result<String, RunError>>,
    encode_ok: bool,
    calls: Mutex<Vec<(String, Vec<String>)>>,
}

impl Fake {
    fn with_device() -> Self {
        Self {
            nodes: vec!["/dev/dri/renderD128".to_owned()],
            vainfo: Some(Ok(VAINFO.to_owned())),
            encode_ok: true,
            ..Self::default()
        }
    }

    fn calls(&self) -> Vec<(String, Vec<String>)> {
        self.calls.lock().unwrap().clone()
    }

    fn ran(&self, program: &str, arg: &str) -> bool {
        self.calls()
            .iter()
            .any(|(p, args)| p == program && args.iter().any(|a| a.contains(arg)))
    }
}

#[async_trait::async_trait]
impl CommandRunner for Fake {
    async fn run(
        &self,
        program: &str,
        args: &[String],
        _timeout: Duration,
    ) -> Result<String, RunError> {
        self.calls
            .lock()
            .unwrap()
            .push((program.to_owned(), args.to_vec()));
        match program {
            "vainfo" => self.vainfo.clone().unwrap_or(Err(RunError::NotFound)),
            "ffmpeg" if args.iter().any(|a| a == "-filters") => Ok(FILTERS.to_owned()),
            "ffmpeg" if self.encode_ok => Ok(String::new()),
            _ => Err(RunError::Exit {
                code: Some(1),
                output: "Failed to initialise VAAPI connection\n".to_owned(),
            }),
        }
    }

    fn render_nodes(&self) -> Vec<String> {
        self.nodes.clone()
    }

    fn exists(&self, path: &str) -> bool {
        self.nodes.iter().any(|n| n == path)
    }
}

fn config(mode: Mode, device: Option<&str>) -> ProbeConfig {
    ProbeConfig {
        mode,
        device: device.map(str::to_owned),
    }
}

async fn probed(fake: &Fake, mode: Mode) -> HwAccel {
    let hw = HwAccel::new();
    hw.probe(fake, &config(mode, None)).await;
    hw
}

#[tokio::test]
async fn hwaccel_off_never_probes() {
    let _guard = PROBE_LOCK.lock().await;
    let fake = Fake::with_device();
    let hw = probed(&fake, Mode::Off).await;
    let caps = hw.capabilities().await;
    assert_eq!(caps, HwCaps::software("disabled by HWACCEL=off"));
    // No vainfo, no hardware test encode, no VAAPI tonemap test: the only
    // command is the tonemap probe's filter listing (and its libplacebo
    // test run), which Elixir runs whatever the backend.
    assert!(!fake.calls().iter().any(|(p, _)| p == "vainfo"));
    assert!(!fake.ran("ffmpeg", "vaapi"));
    assert!(fake.ran("ffmpeg", "-filters"));
    assert_eq!(
        Tonemap::current(),
        Tonemap {
            zscale: true,
            libplacebo: true,
            vaapi: false,
        }
    );
    assert!(hw.lease(Priority::Playback).await.is_none());
}

#[tokio::test]
async fn leases_cap_background_to_two() {
    let _guard = PROBE_LOCK.lock().await;
    let fake = Fake::with_device();
    let hw = probed(&fake, Mode::Auto).await;
    assert!(hw.capabilities().await.accelerated());

    let b1 = hw
        .lease(Priority::Background)
        .await
        .expect("first background");
    let _b2 = hw
        .lease(Priority::Background)
        .await
        .expect("second background");
    assert!(
        hw.lease(Priority::Background).await.is_none(),
        "background stops at 2"
    );
    let p1 = hw
        .lease(Priority::Playback)
        .await
        .expect("playback takes the third");
    assert!(hw.lease(Priority::Playback).await.is_none(), "cap is 3");
    assert_eq!(hw.leases_in_use(), 3);

    drop(p1);
    assert!(hw.lease(Priority::Background).await.is_none(), "2 in use");
    drop(b1);
    let _b3 = hw.lease(Priority::Background).await.expect("freed by drop");
    assert_eq!(hw.leases_in_use(), 2);
}

#[tokio::test]
async fn probe_reads_the_vainfo_matrix_and_tonemap() {
    let _guard = PROBE_LOCK.lock().await;
    let fake = Fake::with_device();
    let hw = probed(&fake, Mode::Vaapi).await;
    let caps = hw.capabilities().await;
    assert_eq!(caps.backend, Some(Backend::Vaapi));
    assert_eq!(caps.device.as_deref(), Some("/dev/dri/renderD128"));
    assert_eq!(
        caps.decode_profiles,
        vec![Codec::H264, Codec::Hevc, Codec::Av1]
    );
    assert_eq!(caps.encoders, vec![Codec::H264, Codec::Hevc]);
    assert_eq!(caps.reason.as_deref(), Some("selected by HWACCEL=vaapi"));
    // The test encode goes through the hybrid path on the device.
    assert!(fake.ran("ffmpeg", "vaapi=hw:/dev/dri/renderD128"));
    assert!(fake.ran("ffmpeg", "h264_vaapi"));
    // VAAPI tonemap: an HDR10 clip by libx265, then tonemap_vaapi on it.
    assert!(fake.ran("ffmpeg", "libx265"));
    assert!(fake.ran("ffmpeg", "tonemap_vaapi=format=nv12"));
    assert_eq!(
        Tonemap::current(),
        Tonemap {
            zscale: true,
            libplacebo: true,
            vaapi: true,
        }
    );
}

#[tokio::test]
async fn probe_failures_fall_back_to_software_with_reasons() {
    let _guard = PROBE_LOCK.lock().await;
    let fake = Fake::default();
    let caps = probed(&fake, Mode::Auto).await.capabilities().await;
    assert_eq!(
        caps.reason.as_deref(),
        Some("no render node present under /dev/dri")
    );

    let hw = HwAccel::new();
    hw.probe(&fake, &config(Mode::Auto, Some("/dev/dri/renderD129")))
        .await;
    assert_eq!(
        hw.capabilities().await.reason.as_deref(),
        Some("requested device /dev/dri/renderD129 does not exist")
    );

    let fake = Fake {
        nodes: vec!["/dev/dri/renderD128".into(), "/dev/dri/renderD129".into()],
        vainfo: Some(Ok(VAINFO.to_owned())),
        encode_ok: false,
        ..Fake::default()
    };
    let caps = probed(&fake, Mode::Auto).await.capabilities().await;
    assert!(!caps.accelerated());
    assert_eq!(
        caps.reason.as_deref(),
        Some(
            "/dev/dri/renderD128: Failed to initialise VAAPI connection; \
             /dev/dri/renderD129: Failed to initialise VAAPI connection"
        )
    );

    let fake = Fake {
        nodes: vec!["/dev/dri/renderD128".into()],
        ..Fake::default()
    };
    let caps = probed(&fake, Mode::Auto).await.capabilities().await;
    assert_eq!(
        caps.reason.as_deref(),
        Some("/dev/dri/renderD128: vainfo is not installed")
    );
}

#[tokio::test]
async fn no_probe_means_software_and_no_lease() {
    let hw = HwAccel::new();
    assert_eq!(
        hw.capabilities().await,
        HwCaps::software("hardware acceleration probe is not running")
    );
    assert!(hw.lease(Priority::Playback).await.is_none());
}

/// A host with a VAAPI device whose ffmpeg is not installed until the
/// provisioner extracts it: the first probe is software with no tonemapping,
/// and the announced tool change re-runs the probe so both come on without a
/// restart.
struct ProvisionedFake {
    ffmpeg_available: AtomicBool,
    calls: Mutex<Vec<(String, Vec<String>)>>,
}

impl ProvisionedFake {
    fn new() -> Self {
        Self {
            ffmpeg_available: AtomicBool::new(false),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn provision_ffmpeg(&self) {
        self.ffmpeg_available.store(true, Ordering::SeqCst);
    }

    fn ran_ffmpeg(&self) -> bool {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .any(|(program, _)| program == "ffmpeg")
    }
}

#[async_trait::async_trait]
impl CommandRunner for ProvisionedFake {
    async fn run(
        &self,
        program: &str,
        args: &[String],
        _timeout: Duration,
    ) -> Result<String, RunError> {
        self.calls
            .lock()
            .unwrap()
            .push((program.to_owned(), args.to_vec()));
        if program == "ffmpeg" && !self.ffmpeg_available.load(Ordering::SeqCst) {
            return Err(RunError::NotFound);
        }
        match program {
            "vainfo" => Ok(VAINFO.to_owned()),
            "ffmpeg" if args.iter().any(|arg| arg == "-filters") => Ok(FILTERS.to_owned()),
            "ffmpeg" => Ok(String::new()),
            _ => Err(RunError::NotFound),
        }
    }

    fn render_nodes(&self) -> Vec<String> {
        vec!["/dev/dri/renderD128".to_owned()]
    }

    fn exists(&self, path: &str) -> bool {
        path == "/dev/dri/renderD128"
    }
}

#[tokio::test]
async fn reprobe_after_ffmpeg_is_provisioned() {
    let _guard = PROBE_LOCK.lock().await;
    let db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config_handle = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);

    let fake = Arc::new(ProvisionedFake::new());
    let hw = HwAccel::new();
    hw.probe(fake.as_ref(), &config(Mode::Auto, None)).await;
    let caps = hw.capabilities().await;
    assert!(!caps.accelerated());
    assert_eq!(
        caps.reason.as_deref(),
        Some("/dev/dri/renderD128: ffmpeg is not installed")
    );
    assert_eq!(Tonemap::current(), Tonemap::NONE);
    assert!(hw.lease(Priority::Playback).await.is_none());
    assert!(fake.ran_ffmpeg());

    let events = EventBus::new(8);
    spawn_tool_watcher(&events, config_handle, hw.clone(), fake.clone());
    fake.provision_ffmpeg();
    events.publish(MediaToolsChanged);

    let caps = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let caps = hw.capabilities().await;
            if caps.accelerated() {
                break caps;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the provisioned ffmpeg triggers a re-probe");
    assert_eq!(caps.device.as_deref(), Some("/dev/dri/renderD128"));
    assert_eq!(caps.encoders, vec![Codec::H264, Codec::Hevc]);
    assert_eq!(
        Tonemap::current(),
        Tonemap {
            zscale: true,
            libplacebo: true,
            vaapi: true,
        }
    );
    assert!(hw.lease(Priority::Playback).await.is_some());
}

#[tokio::test]
async fn repeated_failures_demote_one_codec() {
    let _guard = PROBE_LOCK.lock().await;
    let fake = Fake::with_device();
    let hw = probed(&fake, Mode::Auto).await;
    hw.report_failure(Some("HEVC"));
    hw.report_failure(Some("hevc"));
    hw.report_failure(Some("H.264 (High)")); // not an ffprobe name: ignored
    hw.report_failure(None);
    assert!(hw.capabilities().await.can_decode(Some("hevc")));
    hw.report_failure(Some("h265"));
    let caps = hw.capabilities().await;
    assert!(!caps.can_decode(Some("hevc")), "third failure demotes");
    assert!(caps.can_decode(Some("h264")) && caps.can_decode(Some("av1")));
}

#[test]
fn vainfo_and_filter_listings_parse() {
    let matrix = parse_vainfo(VAINFO);
    assert_eq!(matrix.encoders, vec![Codec::H264, Codec::Hevc]);
    let filters = parse_filters(FILTERS);
    assert!(filters.zscale && filters.tonemap && filters.libplacebo && filters.tonemap_vaapi);
    assert_eq!(parse_filters("zscale\n"), Filters::default());
}

/// `Loader.parse_hwaccel/1` trims and downcases `HWACCEL`.
#[tokio::test]
async fn hwaccel_env_is_case_insensitive() {
    let db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    for (raw, mode) in [
        ("OFF", Mode::Off),
        (" Vaapi ", Mode::Vaapi),
        ("off", Mode::Off),
        ("AUTO", Mode::Auto),
        ("bogus", Mode::Auto),
    ] {
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::from([("HWACCEL".to_owned(), raw.to_owned())]),
        };
        let config = load(&opts, db.db()).await.unwrap();
        assert_eq!(ProbeConfig::from_config(&config).mode, mode, "{raw:?}");
    }
}

/// No VAAPI off Linux: auto mode encodes in software.
#[cfg(not(target_os = "linux"))]
#[tokio::test]
async fn auto_mode_is_software_off_linux() {
    let caps = mydia_streaming::hls::hwaccel::probe(
        &mydia_streaming::hls::hwaccel::SystemRunner,
        &config(Mode::Auto, None),
    )
    .await;
    assert!(caps.backend.is_none(), "{caps:?}");
}

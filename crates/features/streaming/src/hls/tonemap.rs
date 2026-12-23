//! HDR to SDR: which method an encode uses (`HardwareAccel.Args.tonemap_method/3`),
//! its filter chains (`args.ex:143-176`), and the boot probe of what this
//! host's ffmpeg can do (`Mydia.Streaming.Tonemap.Probe`).
//!
//! The capability itself is [`crate::compat::Tonemap`], stored with
//! `Tonemap::set_current` once [`probe`] has run.

use std::time::Duration;

use crate::compat::{Hdr, HdrBase, Tonemap};
use crate::hls::args::{Tier, height_expression};
use crate::hls::hwaccel::{CommandRunner, RunError};

/// How an HDR source becomes SDR.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TonemapMethod {
    /// CPU: zscale to linear light, `tonemap=hable`, back to bt709.
    Zscale,
    /// Vulkan: libplacebo, the only one that reshapes Dolby Vision profile 5.
    Libplacebo,
    /// `tonemap_vaapi`, only on the full hardware tier.
    Vaapi,
}

impl TonemapMethod {
    /// Elixir's atom name, for logs.
    pub fn name(self) -> &'static str {
        match self {
            Self::Zscale => "zscale",
            Self::Libplacebo => "libplacebo",
            Self::Vaapi => "vaapi",
        }
    }
}

/// `Args.tonemap_method/3`: the method for `hdr`, given what the server can
/// do and the tier the hardware would otherwise encode on. `None` for SDR
/// or HDR this server cannot tonemap.
pub fn method(tonemap: &Tonemap, hdr: &Hdr, tier: Tier) -> Option<TonemapMethod> {
    if hdr.is_sdr() || !tonemap.can_tonemap(hdr) {
        None
    } else if hdr.base.is_none() {
        Some(TonemapMethod::Libplacebo)
    } else if tier == Tier::FullHardware
        && matches!(hdr.base, Some(HdrBase::Hdr10 | HdrBase::Hdr10Plus))
        && tonemap.vaapi
    {
        Some(TonemapMethod::Vaapi)
    } else if tonemap.zscale {
        Some(TonemapMethod::Zscale)
    } else {
        Some(TonemapMethod::Libplacebo)
    }
}

/// The `-vf` value of a tonemapping encode: the scale clamp to `height`
/// plus the method's chain. `Vaapi` is the full hardware chain; the other
/// two run on the software tier.
pub fn filter_chain(method: TonemapMethod, height: Option<i64>, hdr: &Hdr) -> String {
    let h = height_expression(height);
    match method {
        // The first zscale states its input from the HDR base rather than
        // trusting the stream's colour tags: an untagged stream otherwise
        // fails with "no path between colorspaces".
        TonemapMethod::Zscale => format!(
            "scale=-2:{h},zscale=tin={}:pin=bt2020:min=bt2020nc:t=linear:npl=100,\
             format=gbrpf32le,zscale=p=bt709,\
             tonemap=tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv,format=yuv420p",
            zscale_transfer_in(hdr.base)
        ),
        TonemapMethod::Libplacebo => format!(
            "libplacebo=w=-2:h={h}:colorspace=bt709:\
             color_primaries=bt709:color_trc=bt709:range=tv:tonemapping=bt.2390:\
             apply_dolbyvision=1:format=yuv420p"
        ),
        TonemapMethod::Vaapi => {
            format!("scale_vaapi=w=-2:h={h},tonemap_vaapi=format=nv12:t=bt709:m=bt709:p=bt709")
        }
    }
}

/// zscale's `tin`. The zscale method is only chosen with a base layer
/// (no base means libplacebo), so `None` cannot reach here in practice;
/// Elixir has no clause for it either, and PQ is the common case.
fn zscale_transfer_in(base: Option<HdrBase>) -> &'static str {
    match base {
        Some(HdrBase::Hlg) => "arib-std-b67",
        _ => "smpte2084",
    }
}

/// Per-run budget (`Tonemap.Probe` `@probe_timeout_ms`).
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

const SOURCE: &[&str] = &[
    "-f",
    "lavfi",
    "-i",
    "testsrc=size=320x240:duration=0.2:rate=5",
    "-frames:v",
    "1",
];
const SINK: &[&str] = &["-f", "null", "-"];

const HDR10_X265: &str = "log-level=error:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:\
    master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):\
    max-cll=1000,400:hdr10=1:repeat-headers=1";

/// Which of the filters of interest `ffmpeg -filters` lists
/// (`Tonemap.Filters`). A listing is not proof a filter works.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one flag per listed filter, as Elixir's struct"
)]
pub struct Filters {
    pub zscale: bool,
    pub tonemap: bool,
    pub libplacebo: bool,
    pub tonemap_vaapi: bool,
}

/// `Probe.parse_filters/1`: the second whitespace-separated word of each
/// line is a filter name.
pub fn parse_filters(output: &str) -> Filters {
    let names: Vec<&str> = output
        .lines()
        .filter_map(|line| line.split_whitespace().nth(1))
        .collect();
    let has = |name: &str| names.contains(&name);
    Filters {
        zscale: has("zscale"),
        tonemap: has("tonemap"),
        libplacebo: has("libplacebo"),
        tonemap_vaapi: has("tonemap_vaapi"),
    }
}

/// `Tonemap.Probe.run/1`. `zscale` is trusted from the listing (it needs
/// no device); libplacebo and `tonemap_vaapi` are each run for real, the
/// VAAPI one only when `vaapi` is usable, on an HDR10 clip made with
/// libx265 (it rejects input without mastering-display data).
///
/// Every command names `ffmpeg`; the real runner
/// ([`crate::hls::hwaccel::SystemRunner`]) resolves it through
/// `mydia_media::find_tool` (setting, provisioned copy, then `PATH`), and
/// fake runners match the literal name.
pub async fn probe(runner: &dyn CommandRunner, device: Option<&str>, vaapi: bool) -> Tonemap {
    let output = match runner
        .run(
            "ffmpeg",
            &strings(&["-hide_banner", "-filters"]),
            PROBE_TIMEOUT,
        )
        .await
    {
        Ok(output) => output,
        Err(error) => {
            tracing::info!("Tonemap probe could not list ffmpeg filters: {error}");
            return Tonemap::NONE;
        }
    };
    let filters = parse_filters(&output);
    let zscale = filters.zscale && filters.tonemap;
    let libplacebo = filters.libplacebo && works(runner, "libplacebo", &libplacebo_args()).await;
    let vaapi = vaapi && filters.tonemap_vaapi && vaapi_works(runner, device).await;
    Tonemap {
        zscale,
        libplacebo,
        vaapi,
    }
}

fn libplacebo_args() -> Vec<String> {
    let mut args = strings(&[
        "-hide_banner",
        "-loglevel",
        "error",
        "-init_hw_device",
        "vulkan",
    ]);
    args.extend(strings(SOURCE));
    args.extend(strings(&["-vf", "libplacebo=format=yuv420p"]));
    args.extend(strings(SINK));
    args
}

/// The clip goes into a throwaway directory that is always removed.
async fn vaapi_works(runner: &dyn CommandRunner, device: Option<&str>) -> bool {
    let Ok(dir) = tempfile::Builder::new()
        .prefix("mydia-tonemap-probe-")
        .tempdir()
    else {
        return false;
    };
    let clip = dir.path().join("hdr10.mkv");
    let clip = clip.to_string_lossy();
    works(runner, "hdr10_clip", &clip_args(&clip)).await
        && works(runner, "tonemap_vaapi", &vaapi_args(device, &clip)).await
}

fn clip_args(path: &str) -> Vec<String> {
    let mut args = strings(&[
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x240:rate=1",
        "-frames:v",
        "1",
        "-vf",
        "format=yuv420p10le",
        "-c:v",
        "libx265",
        "-preset",
        "ultrafast",
        "-pix_fmt",
        "yuv420p10le",
        "-color_primaries",
        "bt2020",
        "-color_trc",
        "smpte2084",
        "-colorspace",
        "bt2020nc",
        "-x265-params",
        HDR10_X265,
        "-y",
    ]);
    args.push(path.to_owned());
    args
}

fn vaapi_args(device: Option<&str>, clip: &str) -> Vec<String> {
    let device = device.unwrap_or("/dev/dri/renderD128");
    let mut args = strings(&["-hide_banner", "-loglevel", "error", "-init_hw_device"]);
    args.push(format!("vaapi=hw:{device}"));
    args.extend(strings(&["-filter_hw_device", "hw", "-i"]));
    args.push(clip.to_owned());
    args.extend(strings(&[
        "-vf",
        "format=p010,hwupload,tonemap_vaapi=format=nv12",
        "-frames:v",
        "1",
    ]));
    args.extend(strings(SINK));
    args
}

async fn works(runner: &dyn CommandRunner, name: &str, args: &[String]) -> bool {
    match runner.run("ffmpeg", args, PROBE_TIMEOUT).await {
        Ok(_) => true,
        Err(RunError::Exit { output, .. }) => {
            tracing::info!("ffmpeg {name} test run failed: {}", output.trim());
            false
        }
        Err(error) => {
            tracing::info!("ffmpeg {name} test run failed: {error}");
            false
        }
    }
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|&a| a.to_owned()).collect()
}

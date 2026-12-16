//! Port of `Mydia.Library.SegmentDetection.Fingerprint` and its `Fpcalc`
//! implementation: one unsigned 32-bit hash per audio frame over a window
//! of a file. ffmpeg decodes the window to mono 11025 Hz WAV; Chromaprint's
//! `fpcalc -raw` hashes it.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use mydia_media::{MediaError, Tool, Tools};

use super::SegError;

/// A fingerprint and the frame duration that turns positions back into time.
#[derive(Debug, Clone, PartialEq)]
pub struct FpResult {
    pub hashes: Vec<u32>,
    pub frame_ms: f64,
    /// Where in the file the window began.
    pub window_start_ms: i64,
}

/// Produces fingerprints (Elixir's `Fingerprint` behaviour). Register an
/// `Arc<dyn Fingerprinter>` in `Services` to replace [`Fpcalc`] (tests).
#[mydia_jobs::async_trait]
pub trait Fingerprinter: Send + Sync {
    /// Whether this implementation can run (`available?/0`).
    fn available(&self) -> bool;

    /// `length_s` seconds of `path` from `start_s`.
    async fn fingerprint(
        &self,
        path: &Path,
        start_s: f64,
        length_s: f64,
    ) -> Result<FpResult, SegError>;
}

/// `fpcalc` from `PATH`, fed by ffmpeg.
#[derive(Debug, Default, Clone, Copy)]
pub struct Fpcalc;

const SAMPLE_RATE: &str = "11025";
const DECODE_TIMEOUT: Duration = Duration::from_mins(10);
const FPCALC_TIMEOUT: Duration = Duration::from_mins(10);

// SIMPLIFIED(job:Mydia.Jobs.SegmentDetection): `fpcalc` is looked up on `PATH`
// only; Elixir's `config :mydia, :fpcalc_path` override is not ported.
fn executable() -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("fpcalc"))
        .find(|c| {
            std::fs::metadata(c).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// Removes the temporary WAV however the fingerprint ends.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[mydia_jobs::async_trait]
impl Fingerprinter for Fpcalc {
    fn available(&self) -> bool {
        executable().is_some()
    }

    async fn fingerprint(
        &self,
        path: &Path,
        start_s: f64,
        length_s: f64,
    ) -> Result<FpResult, SegError> {
        let tmp = TempFile(
            std::env::temp_dir().join(format!("mydia_fp_{}.wav", uuid::Uuid::new_v4().simple())),
        );
        let binary = executable().ok_or(SegError::Atom("fpcalc_not_found"))?;
        let tools = Tools::from_env().map_err(|_| SegError::Atom("ffmpeg_not_found"))?;
        decode_window(&tools, path, start_s, length_s, &tmp.0).await?;
        let output = run_fpcalc(&binary, &tmp.0, length_s).await?;
        let mut result = parse_output(&output)?;
        result.window_start_ms = super::chapters::round(start_s * 1000.0).max(0);
        Ok(result)
    }
}

async fn decode_window(
    tools: &Tools,
    path: &Path,
    start_s: f64,
    length_s: f64,
    tmp: &Path,
) -> Result<(), SegError> {
    // Input seeking first; some containers only seek on the output side.
    match tools
        .run(
            Tool::Ffmpeg,
            &decode_args(path, start_s, length_s, tmp, true),
            DECODE_TIMEOUT,
        )
        .await
    {
        Ok(_) => Ok(()),
        Err(MediaError::Failed { .. }) => tools
            .run(
                Tool::Ffmpeg,
                &decode_args(path, start_s, length_s, tmp, false),
                DECODE_TIMEOUT,
            )
            .await
            .map(|_| ())
            .map_err(SegError::from_media("ffmpeg")),
        Err(other) => Err(SegError::from_media("ffmpeg")(other)),
    }
}

fn decode_args(
    path: &Path,
    start_s: f64,
    length_s: f64,
    tmp: &Path,
    input_seek: bool,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["-nostdin".into()];
    let seek: [OsString; 4] = [
        "-ss".into(),
        start_s.to_string().into(),
        "-t".into(),
        length_s.to_string().into(),
    ];
    if input_seek {
        args.extend(seek);
        args.extend(["-i".into(), path.into()]);
    } else {
        args.extend(["-i".into(), path.into()]);
        args.extend(seek);
    }
    args.extend(
        ["-vn", "-ac", "1", "-ar", SAMPLE_RATE, "-f", "wav", "-y"]
            .into_iter()
            .map(OsString::from),
    );
    args.push(tmp.into());
    args
}

async fn run_fpcalc(binary: &Path, tmp: &Path, length_s: f64) -> Result<String, SegError> {
    let length = super::chapters::round(length_s.ceil()) + 1;
    let child = tokio::process::Command::new(binary)
        .arg("-raw")
        .arg("-length")
        .arg(length.to_string())
        .arg(tmp)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| SegError::Atom("fpcalc_not_found"))?;
    let output = tokio::time::timeout(FPCALC_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| SegError::Atom("timeout"))?
        .map_err(|e| SegError::Other(e.to_string()))?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    if output.status.success() {
        Ok(text)
    } else {
        Err(SegError::Tool {
            tag: "fpcalc_error",
            code: output.status.code(),
            output: text,
        })
    }
}

/// Parses `fpcalc -raw` output (`parse_output/1`).
pub fn parse_output(output: &str) -> Result<FpResult, SegError> {
    let fields: HashMap<&str, &str> = output
        .split('\n')
        .filter(|l| !l.is_empty())
        .filter_map(|l| l.split_once('='))
        .collect();
    let duration = fields
        .get("DURATION")
        .and_then(|raw| leading_float(raw))
        .filter(|d| *d > 0.0)
        .ok_or(SegError::Atom("no_duration"))?;
    let hashes: Vec<u32> = fields
        .get("FINGERPRINT")
        .map(|raw| {
            raw.split(',')
                .filter(|v| !v.is_empty())
                .filter_map(|v| leading_int(v.trim()))
                .map(|n| u32::try_from(n & 0xFFFF_FFFF).unwrap_or(0))
                .collect()
        })
        .unwrap_or_default();
    if hashes.is_empty() {
        return Err(SegError::Atom("no_fingerprint"));
    }
    #[allow(clippy::cast_precision_loss, reason = "frame counts are small")]
    let frame_ms = duration * 1000.0 / hashes.len() as f64;
    Ok(FpResult {
        hashes,
        frame_ms,
        window_start_ms: 0,
    })
}

/// Elixir `Float.parse/1`: the longest numeric prefix.
fn leading_float(raw: &str) -> Option<f64> {
    let end = raw
        .char_indices()
        .take_while(|(i, c)| {
            c.is_ascii_digit() || *c == '.' || (*i == 0 && (*c == '-' || *c == '+'))
        })
        .map(|(i, c)| i + c.len_utf8())
        .last()?;
    raw[..end].parse().ok()
}

/// Elixir `Integer.parse/1`: the longest integer prefix.
fn leading_int(raw: &str) -> Option<i64> {
    let end = raw
        .char_indices()
        .take_while(|(i, c)| c.is_ascii_digit() || (*i == 0 && (*c == '-' || *c == '+')))
        .map(|(i, c)| i + c.len_utf8())
        .last()?;
    raw[..end].parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_raw_fpcalc_output() {
        let out = "DURATION=12\nFINGERPRINT=1,2,-1, 4294967297 ,x\n";
        let r = parse_output(out).expect("parse");
        assert_eq!(r.hashes, vec![1, 2, 0xFFFF_FFFF, 1]);
        assert!((r.frame_ms - 3000.0).abs() < 1e-9);
        assert_eq!(
            parse_output("FINGERPRINT=1"),
            Err(SegError::Atom("no_duration"))
        );
        assert_eq!(
            parse_output("DURATION=0\nFINGERPRINT=1"),
            Err(SegError::Atom("no_duration"))
        );
        assert_eq!(
            parse_output("DURATION=3.5"),
            Err(SegError::Atom("no_fingerprint"))
        );
        assert_eq!(
            parse_output("DURATION=3.5\nFINGERPRINT="),
            Err(SegError::Atom("no_fingerprint"))
        );
    }

    #[test]
    fn decode_seeks_on_the_input_then_the_output() {
        let a = decode_args(
            Path::new("/m/e.mkv"),
            1234.5,
            60.0,
            Path::new("/t.wav"),
            true,
        );
        let a: Vec<String> = a.iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert_eq!(
            a.join(" "),
            "-nostdin -ss 1234.5 -t 60 -i /m/e.mkv -vn -ac 1 -ar 11025 -f wav -y /t.wav"
        );
        let b = decode_args(Path::new("/m/e.mkv"), 0.0, 60.0, Path::new("/t.wav"), false);
        let b: Vec<String> = b.iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert_eq!(b[1..5].join(" "), "-i /m/e.mkv -ss 0");
    }
}

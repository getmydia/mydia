//! Port of `Mydia.Library.SegmentDetection.Boundary`: snaps a detected
//! credits end to the last black transition within 20 s either side.
//! Every failure returns the original end.
//!
//! Elixir reads `blackdetect`'s log lines from stderr. `mydia-media` keeps
//! only a five-line stderr tail, so the black starts are written by a
//! `metadata` filter to a temporary file instead (`lavfi.black_start=<s>`);
//! [`parse_black_intervals`] reads either form.

use std::ffi::OsString;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use mydia_media::{Tool, Tools};
use regex::Regex;

use crate::storage::redact_text;

const WINDOW_MS: i64 = 20_000;
const MIN_BLACK_DURATION: &str = "0.05";
const PICTURE_THRESHOLD: &str = "0.98";
const TIMEOUT: Duration = Duration::from_mins(5);

/// The refined end in ms, or `end_ms` unchanged.
pub async fn refine_end(tools: &Tools, path: &Path, end_ms: i64) -> i64 {
    let (start, length) = search_window(end_ms);
    let out = std::env::temp_dir().join(format!("mydia_bd_{}.txt", uuid::Uuid::new_v4().simple()));
    let filter = format!(
        "blackdetect=d={MIN_BLACK_DURATION}:pic_th={PICTURE_THRESHOLD},\
         metadata=mode=print:key=lavfi.black_start:file={}",
        filter_value(&mydia_core::paths::to_stored(&out))
    );
    let args: Vec<OsString> = vec![
        "-nostdin".into(),
        "-ss".into(),
        seconds(start).into(),
        "-t".into(),
        seconds(length).into(),
        "-i".into(),
        path.into(),
        "-vf".into(),
        filter.into(),
        "-an".into(),
        "-f".into(),
        "null".into(),
        "-".into(),
    ];
    let result = tools.run(Tool::Ffmpeg, &args, TIMEOUT).await;
    let text = tokio::fs::read_to_string(&out).await.unwrap_or_default();
    let _ = tokio::fs::remove_file(&out).await;
    match result {
        Ok(_) => pick_end(&parse_black_intervals(&text, start), end_ms),
        Err(e) => {
            tracing::debug!(
                error = %redact_text(&e.to_string()),
                "Skipping credits boundary refinement"
            );
            end_ms
        }
    }
}

/// `value` quoted for a filtergraph option: the option parser still splits
/// on `:` and unescapes `\\` inside the quotes (a Windows drive), and a `'`
/// leaves the quotes as an escaped quote for both levels.
fn filter_value(value: &str) -> String {
    let inner = value.replace('\\', "\\\\").replace(':', "\\:");
    format!("'{}'", inner.replace('\'', "'\\\\\\''"))
}

#[expect(
    clippy::cast_precision_loss,
    reason = "millisecond values of real media"
)]
fn seconds(ms: i64) -> String {
    (ms as f64 / 1000.0).to_string()
}

/// `{window_start_ms, window_length_ms}`: `end_ms` ± 20 s, clamped at 0
/// (`search_window/1`).
#[must_use]
pub fn search_window(end_ms: i64) -> (i64, i64) {
    let start = (end_ms - WINDOW_MS).max(0);
    let end = (end_ms + WINDOW_MS).max(0);
    (start, end - start)
}

#[expect(
    clippy::expect_used,
    reason = "static pattern, covered by the unit tests"
)]
static BLACK_START: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"black_start[:=]([0-9]+(?:\.[0-9]+)?)").expect("static pattern"));

/// Absolute black starts in ms (`parse_black_intervals/2`).
#[must_use]
pub fn parse_black_intervals(output: &str, window_start_ms: i64) -> Vec<i64> {
    BLACK_START
        .captures_iter(output)
        .filter_map(|c| c[1].parse::<f64>().ok())
        .map(|s| window_start_ms + super::chapters::round(s * 1000.0))
        .collect()
}

/// The latest black start, or `end_ms` when there is none (`pick_end/2`).
#[must_use]
pub fn pick_end(candidates: &[i64], end_ms: i64) -> i64 {
    candidates.iter().copied().max().unwrap_or(end_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_and_parsing() {
        assert_eq!(search_window(100_000), (80_000, 40_000));
        assert_eq!(search_window(5_000), (0, 25_000));
        let log = "[blackdetect @ 0x1] black_start:2.5 black_end:3 black_duration:0.5\n\
                   frame:1 pts:2 pts_time:4.04\nlavfi.black_start=4.04\nblack_start:oops";
        assert_eq!(parse_black_intervals(log, 80_000), vec![82_500, 84_040]);
        assert_eq!(pick_end(&[82_500, 84_040], 1), 84_040);
        assert_eq!(pick_end(&[], 7), 7);
    }

    #[test]
    fn filter_values_escape_drives_and_quotes() {
        assert_eq!(filter_value("/tmp/a.txt"), "'/tmp/a.txt'");
        assert_eq!(filter_value("C:/Temp/a.txt"), r"'C\:/Temp/a.txt'");
        assert_eq!(filter_value("C:/O'Brien/a"), r"'C\:/O'\\\''Brien/a'");
    }
}

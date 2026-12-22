//! `Mydia.Library.ContentProbe`: classifies a file as media or not by
//! reading its container headers with ffprobe. Used for files rejected on
//! extension alone, to tell an obfuscated release from a fake one.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use mydia_media::{MediaError, Tool, Tools};
use serde_json::{Value, json};

/// Minimum file size, in bytes, before an extension-rejected file is probed
/// (`ImportCandidates.probe_size_floor/0`).
pub(crate) const PROBE_SIZE_FLOOR: i64 = 10_485_760;

/// Maximum number of files probed per download
/// (`ImportCandidates.probe_cap/0`).
pub(crate) const PROBE_CAP: usize = 20;

/// `ContentProbe.@timeout_ms`.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// `ContentProbe.probe/1`: a verdict map with string keys, ready to store in
/// the download's JSON metadata.
pub(crate) async fn probe(path: &str) -> Value {
    let Some(ffprobe) = mydia_media::find_tool("ffprobe") else {
        return verdict("unknown", "ffprobe not installed");
    };
    match tokio::fs::metadata(path).await {
        Ok(meta) if meta.is_file() => {}
        _ => return verdict("unknown", "file not found"),
    }
    run(ffprobe, path).await
}

async fn run(ffprobe: PathBuf, path: &str) -> Value {
    let tools = Tools::new(ffprobe.clone(), ffprobe);
    let args: Vec<OsString> = [
        "-v",
        "error",
        "-show_entries",
        "format=format_name,duration",
        "-show_entries",
        "stream=codec_type,codec_name",
        "-of",
        "default=noprint_wrappers=1",
        path,
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    match tools.run_merged(Tool::Ffprobe, &args, PROBE_TIMEOUT).await {
        Ok(output) => classify(&String::from_utf8_lossy(&output)),
        Err(MediaError::Timeout) => verdict("unknown", "probe timed out"),
        Err(MediaError::Failed { stderr_tail, .. }) => {
            verdict("not_media", &first_line(&stderr_tail))
        }
        Err(_) => verdict("unknown", "probe failed"),
    }
}

fn verdict(status: &str, detail: &str) -> Value {
    json!({"status": status, "detail": detail})
}

fn classify(output: &str) -> Value {
    let fields = parse_fields(output);
    let has_av_stream = fields
        .get("codec_type")
        .is_some_and(|types| types.iter().any(|kind| kind == "video" || kind == "audio"));
    if fields.contains_key("format_name") && has_av_stream {
        verdict("media", &summarize(&fields))
    } else {
        verdict("not_media", "no audio or video stream")
    }
}

fn parse_fields(output: &str) -> HashMap<String, Vec<String>> {
    let mut fields: HashMap<String, Vec<String>> = HashMap::new();
    for line in output.split('\n').filter(|line| !line.is_empty()) {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        fields
            .entry(key.trim().to_owned())
            .or_default()
            .push(value.trim().to_owned());
    }
    fields
}

fn summarize(fields: &HashMap<String, Vec<String>>) -> String {
    let first = |key: &str| fields.get(key).and_then(|values| values.first());
    [
        first("format_name").cloned(),
        first("duration").and_then(|raw| format_duration(raw)),
        first("codec_name").cloned(),
    ]
    .into_iter()
    .flatten()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(", ")
}

fn format_duration(raw: &str) -> Option<String> {
    let seconds: f64 = raw.trim().parse().ok()?;
    if seconds <= 0.0 {
        return None;
    }
    let total = Duration::try_from_secs_f64(seconds).ok()?.as_secs();
    Some(format!("{}:{:02}", total / 60, total % 60))
}

fn first_line(output: &[String]) -> String {
    output.iter().find(|line| !line.is_empty()).map_or_else(
        || "unreadable".to_owned(),
        |line| line.chars().take(200).collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_a_media_verdict_like_elixir() {
        let output = "codec_name=h264\ncodec_type=video\ncodec_name=aac\ncodec_type=audio\n\
                      format_name=mov,mp4,m4a,3gp,3g2,mj2\nduration=2.000000\n";
        assert_eq!(
            classify(output),
            json!({"status": "media", "detail": "mov,mp4,m4a,3gp,3g2,mj2, 0:02, h264"})
        );
    }

    #[test]
    fn classifies_missing_streams_and_errors_as_not_media() {
        assert_eq!(
            classify("format_name=image2\nduration=1.0\n"),
            json!({"status": "not_media", "detail": "no audio or video stream"})
        );
        assert_eq!(
            first_line(&["payload.exe: Invalid data found when processing input".to_owned()]),
            "payload.exe: Invalid data found when processing input"
        );
        assert_eq!(first_line(&[]), "unreadable");
    }
}

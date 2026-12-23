//! Names inside an HLS session directory (`Mydia.Streaming.SessionFiles`,
//! the name side of `SessionSubtitles`): path safety, content types, cache
//! headers and the subtitle file names.

use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use uuid::Uuid;

/// A file a session serves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFile {
    pub path: PathBuf,
    pub content_type: &'static str,
    pub cache_control: &'static str,
}

impl SessionFile {
    /// `path`, served under the name `name` (which picks the headers).
    pub fn new(path: PathBuf, name: &str) -> Self {
        Self {
            path,
            content_type: content_type(name),
            cache_control: cache_control(name),
        }
    }
}

/// `SessionFiles.safe_path/2`: `name` relative to `dir`, refusing an
/// absolute name and anything that climbs out of it. `None` is a traversal.
pub fn safe_path(dir: &Path, name: &str) -> Option<PathBuf> {
    let relative = Path::new(name);
    if name.is_empty() || relative.is_absolute() {
        return None;
    }
    let mut out = dir.to_path_buf();
    let mut depth = 0usize;
    for component in relative.components() {
        match component {
            Component::Normal(part) => {
                out.push(part);
                depth += 1;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if depth == 0 {
                    return None;
                }
                out.pop();
                depth -= 1;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    // The directory itself is not a file inside it.
    (depth > 0).then_some(out)
}

/// `SessionFiles.content_type/1`, by extension. Elixir's HTTP controller
/// passes this to `Plug.Conn.put_resp_content_type/3`, which appends
/// `; charset=utf-8`; p2p responses send the bare type.
pub fn content_type(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    match ext {
        "m3u8" => "application/vnd.apple.mpegurl",
        "ts" => "video/mp2t",
        "mp4" | "m4v" => "video/mp4",
        "m4s" => "video/iso.segment",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "vtt" => "text/vtt",
        "mks" => "application/x-matroska",
        "jpg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

/// Playlists change as the encoder runs, and subtitle files are stable for
/// a session but not across sessions: `no-cache`. Segments never change.
pub fn cache_control(name: &str) -> &'static str {
    match Path::new(name).extension().and_then(|e| e.to_str()) {
        Some("m3u8" | "vtt" | "mks") => "no-cache",
        _ => "public, max-age=31536000, immutable",
    }
}

/// The track of a text subtitle file name, `subs_<index or UUID>.vtt`
/// (`SessionSubtitles.track_id_from_filename/1`), as the text the
/// subtitles service parses.
pub fn text_subtitle_track(name: &str) -> Option<&str> {
    let id = name.strip_prefix("subs_")?.strip_suffix(".vtt")?;
    let digits = !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit());
    let uuid = id.len() == 36 && Uuid::parse_str(id).is_ok();
    (digits || uuid).then_some(id)
}

/// The stream index of a bitmap subtitle file name, `subs_<index>.mks`.
pub fn image_subtitle_index(name: &str) -> Option<u32> {
    decimal(name.strip_prefix("subs_")?.strip_suffix(".mks")?)
}

/// The stream index and the playback position in seconds of a subtitle window
/// file name, `subs_<index>.at_<seconds>.vtt`.
pub fn window_subtitle(name: &str) -> Option<(u32, u64)> {
    let (index, at_s) = name
        .strip_prefix("subs_")?
        .strip_suffix(".vtt")?
        .split_once(".at_")?;
    Some((decimal(index)?, decimal(at_s)?))
}

/// The stream index of a whole text track's file name,
/// `subs_<index>.full.vtt`.
pub fn full_subtitle(name: &str) -> Option<u32> {
    decimal(name.strip_prefix("subs_")?.strip_suffix(".full.vtt")?)
}

/// Whether `path` is named like a window or a whole track. Those are answered
/// by name only: a window on disk may be older than the track's offset.
pub fn is_live_subtitle(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| window_subtitle(name).is_some() || full_subtitle(name).is_some())
}

/// A number of digits only: `parse` alone takes a leading `+`.
fn decimal<T: FromStr>(text: &str) -> Option<T> {
    text.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_path_stays_inside() {
        let dir = Path::new("/tmp/hls/abc");
        assert_eq!(
            safe_path(dir, "segment_00001.ts"),
            Some(PathBuf::from("/tmp/hls/abc/segment_00001.ts"))
        );
        assert_eq!(
            safe_path(dir, "0/index.m3u8"),
            Some(PathBuf::from("/tmp/hls/abc/0/index.m3u8"))
        );
        assert_eq!(safe_path(dir, "../abcdef/x.ts"), None);
        assert_eq!(safe_path(dir, "/etc/passwd"), None);
        assert_eq!(safe_path(dir, "a/../../x"), None);
        assert_eq!(safe_path(dir, "."), None);
        assert_eq!(safe_path(dir, ""), None);
    }

    #[test]
    fn subtitle_names() {
        assert_eq!(text_subtitle_track("subs_3.vtt"), Some("3"));
        let uuid = "0b1e8f3a-6c55-4f6b-9a33-2d6f0f6f3f10";
        assert_eq!(text_subtitle_track(&format!("subs_{uuid}.vtt")), Some(uuid));
        assert_eq!(text_subtitle_track("subs_3.vtt.exe"), None);
        assert_eq!(text_subtitle_track("subs_../x.vtt"), None);
        assert_eq!(text_subtitle_track("subs_.vtt"), None);
        assert_eq!(image_subtitle_index("subs_4.mks"), Some(4));
        assert_eq!(image_subtitle_index("subs_x.mks"), None);
    }

    #[test]
    fn subtitle_window_and_full_names() {
        assert_eq!(window_subtitle("subs_7.at_764.vtt"), Some((7, 764)));
        for name in [
            "subs_7.at_.vtt",
            "subs_7.at_-1.vtt",
            "subs_7.at_+1.vtt",
            "subs_7.at_1.5.vtt",
            "subs_7.at_99999999999999999999.vtt",
            "subs_.at_1.vtt",
            "subs_x.at_1.vtt",
            "subs_+7.at_1.vtt",
            "subs_7.at_1.vtt.exe",
            "subs_7.at_../1.vtt",
            "subs_7.vtt",
            "subs_7.full.vtt",
        ] {
            assert_eq!(window_subtitle(name), None, "{name}");
        }
        assert_eq!(full_subtitle("subs_7.full.vtt"), Some(7));
        for name in [
            "subs_x.full.vtt",
            "subs_.full.vtt",
            "subs_+7.full.vtt",
            "subs_7.full.vtt.exe",
            "subs_7.vtt",
            "subs_7.at_764.vtt",
        ] {
            assert_eq!(full_subtitle(name), None, "{name}");
        }
        assert_eq!(text_subtitle_track("subs_7.full.vtt"), None);
        assert_eq!(text_subtitle_track("subs_7.at_764.vtt"), None);
    }

    #[test]
    fn headers_by_extension() {
        assert_eq!(
            cache_control("segment_00000.ts"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(cache_control("index.m3u8"), "no-cache");
        assert_eq!(cache_control("subs_1.vtt"), "no-cache");
        assert_eq!(cache_control("subs_1.mks"), "no-cache");
        assert_eq!(content_type("subs_1.vtt"), "text/vtt");
        assert_eq!(content_type("segment_00000.ts"), "video/mp2t");
        assert_eq!(content_type("index.m3u8"), "application/vnd.apple.mpegurl");
        assert_eq!(content_type("unknown.bin"), "application/octet-stream");
    }
}

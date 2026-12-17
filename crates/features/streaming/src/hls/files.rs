//! Names inside an HLS session directory (`Mydia.Streaming.SessionFiles`,
//! the name side of `SessionSubtitles`): path safety, content types, cache
//! headers and the subtitle file names.

use std::path::{Component, Path, PathBuf};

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

/// `SessionFiles.content_type/1`, by extension, with the `; charset=utf-8`
/// that Elixir's `Plug.Conn.put_resp_content_type/3` appends to every HLS
/// response (`text/vtt`, playlists and segments alike).
pub fn content_type(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    match ext {
        "m3u8" => "application/vnd.apple.mpegurl; charset=utf-8",
        "ts" => "video/mp2t; charset=utf-8",
        "mp4" | "m4v" => "video/mp4; charset=utf-8",
        "m4s" => "video/iso.segment; charset=utf-8",
        "mkv" => "video/x-matroska; charset=utf-8",
        "avi" => "video/x-msvideo; charset=utf-8",
        "mov" => "video/quicktime; charset=utf-8",
        "webm" => "video/webm; charset=utf-8",
        "vtt" => "text/vtt; charset=utf-8",
        "mks" => "application/x-matroska; charset=utf-8",
        "jpg" => "image/jpeg; charset=utf-8",
        "png" => "image/png; charset=utf-8",
        "webp" => "image/webp; charset=utf-8",
        _ => "application/octet-stream; charset=utf-8",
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
    let id = name.strip_prefix("subs_")?.strip_suffix(".mks")?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    id.parse().ok()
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
    fn headers_by_extension() {
        assert_eq!(
            cache_control("segment_00000.ts"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(cache_control("index.m3u8"), "no-cache");
        assert_eq!(cache_control("subs_1.vtt"), "no-cache");
        assert_eq!(cache_control("subs_1.mks"), "no-cache");
        assert_eq!(content_type("subs_1.vtt"), "text/vtt; charset=utf-8");
        assert_eq!(
            content_type("segment_00000.ts"),
            "video/mp2t; charset=utf-8"
        );
        assert_eq!(
            content_type("index.m3u8"),
            "application/vnd.apple.mpegurl; charset=utf-8"
        );
        assert_eq!(
            content_type("unknown.bin"),
            "application/octet-stream; charset=utf-8"
        );
    }
}

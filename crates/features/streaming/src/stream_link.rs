//! Stream links (`MydiaWeb.StreamLink`): per-file URLs an external player
//! (VLC, mpv, the OS video app) opens without a session.
//!
//! The path is `/stream/<token>/<filename>`, the token a `Phoenix.Token`
//! with salt `"external stream"` over `{user_id, media_file_id}`, signed with
//! `server.secret_key_base`. Links never expire; the route re-checks the
//! user, the file and access on every request, so a deleted user, a new
//! restriction or a trashed file stops the link at once. The filename is
//! cosmetic (players show it and guess the container from it).

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use mydia_config::{ConfigHandle, ServerConfig};
use mydia_core::clock::Clock;
use mydia_core::plug_crypto::{self, Etf};
use mydia_library::PlayableFile;
use uuid::Uuid;

/// `@salt` in `MydiaWeb.StreamLink`.
pub const SALT: &str = "external stream";
/// `Phoenix.Token.sign/4`'s default `max_age`, embedded in the token (never
/// checked: links are verified with `max_age: :infinity`).
const EMBEDDED_MAX_AGE_S: i64 = 86_400;

/// Signs and verifies stream links with one `secret_key_base`.
#[derive(Clone)]
pub struct StreamLink {
    secret_key_base: String,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for StreamLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamLink").finish_non_exhaustive()
    }
}

impl StreamLink {
    pub fn new(secret_key_base: impl Into<String>, clock: Arc<dyn Clock>) -> Self {
        Self {
            secret_key_base: secret_key_base.into(),
            clock,
        }
    }

    /// Links signed with the current `server.secret_key_base`; `None` when it
    /// is unset or empty.
    pub fn from_config(config: &ConfigHandle, clock: Arc<dyn Clock>) -> Option<Self> {
        let server = config.current().section::<ServerConfig>().ok()?;
        let key = server.secret_key_base.filter(|k| !k.is_empty())?;
        Some(Self::new(key, clock))
    }

    /// `StreamLink.path/2`: `/stream/<token>/<filename>`, the filename
    /// percent-encoded as one path segment.
    pub fn url(&self, user_id: Uuid, file_id: Uuid, filename: &str) -> String {
        let data = Etf::Tuple(vec![
            Etf::text(&user_id.to_string()),
            Etf::text(&file_id.to_string()),
        ]);
        let token = plug_crypto::sign(
            &self.secret_key_base,
            SALT,
            &data,
            self.clock.now().timestamp_millis(),
            EMBEDDED_MAX_AGE_S,
        );
        format!("/stream/{token}/{}", encode_segment(filename))
    }

    /// `StreamLink.verify/1`: the `(user_id, file_id)` a valid token names.
    /// Ids that are not UUIDs are refused here (Elixir finds no row).
    pub fn verify(&self, token: &str) -> Option<(Uuid, Uuid)> {
        let data = plug_crypto::verify(&self.secret_key_base, SALT, token, None, self.clock.now())?;
        let Etf::Tuple(items) = data else {
            return None;
        };
        let [user, file] = items.as_slice() else {
            return None;
        };
        let user = Uuid::parse_str(user.as_text()?).ok()?;
        let file = Uuid::parse_str(file.as_text()?).ok()?;
        Some((user, file))
    }
}

/// `MediaFile.display_name/1`: the file name of its absolute path, else of
/// its relative path, else `Unknown file`. (Elixir also falls back to the
/// legacy `path` column, which `PlayableFile` does not carry.)
pub fn display_name(file: &PlayableFile) -> String {
    file.local_path
        .as_deref()
        .or(file.relative_path.as_deref().map(Path::new))
        .and_then(Path::file_name)
        .map_or_else(
            || "Unknown file".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        )
}

/// Phoenix's verified-route segment encoding:
/// `URI.encode(segment, &URI.char_unreserved?/1)`.
pub fn encode_segment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone as _, Utc};
    use mydia_core::clock::FixedClock;

    use super::*;

    #[test]
    fn segment_encoding_matches_phoenix() {
        // From `stream_link_path` in core's plug_crypto.json (Elixir-built).
        assert_eq!(
            encode_segment("Amélie (2001) #1 [x].mkv"),
            "Am%C3%A9lie%20%282001%29%20%231%20%5Bx%5D.mkv"
        );
        assert_eq!(encode_segment("a-b_c.d~e"), "a-b_c.d~e");
    }

    #[test]
    fn url_round_trips_and_other_salts_fail() {
        let clock = Arc::new(FixedClock::new(
            Utc.timestamp_opt(1_700_000_000, 0).unwrap(),
        ));
        let link = StreamLink::new("k".repeat(64), clock.clone());
        let (user, file) = (Uuid::new_v4(), Uuid::new_v4());
        let url = link.url(user, file, "Film.mkv");
        let token = url.split('/').nth(2).unwrap_or_default();
        assert!(url.ends_with("/Film.mkv"));
        assert_eq!(link.verify(token), Some((user, file)));
        let other = StreamLink::new("j".repeat(64), clock);
        assert_eq!(other.verify(token), None);
    }
}

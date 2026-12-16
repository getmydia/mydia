//! The `events` feed's cursor and type catalog (`Mydia.LibraryApi.Cursor`,
//! `EventFeed`, `Mydia.Plugins.Manifest.event_catalog/0`).

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, SecondsFormat, Utc};
use uuid::Uuid;

/// The v1 plugin event catalog: the types `events` publishes when `types`
/// is omitted, and the only ones it accepts.
pub const EVENT_CATALOG: &[&str] = &[
    "media_item.added",
    "media_item.updated",
    "media_item.removed",
    "media_file.imported",
    "download.completed",
    "download.failed",
    "playback.started",
    "playback.progressed",
    "playback.paused",
    "playback.finished",
    "playback.unwatched",
    "media_request.created",
    "media_request.approved",
    "media_request.rejected",
];

/// Seconds a new event is withheld (`EventFeed.settle_seconds/0`): longer
/// than a blocked event write can take, so the feed never hands out a
/// cursor past an event that is still being stored.
pub const SETTLE_SECONDS: i64 = 35;

/// `<iso8601>|<id>`, base64url without padding (`Cursor.encode/2`).
pub fn encode_cursor(at: DateTime<Utc>, id: Uuid) -> String {
    URL_SAFE_NO_PAD.encode(format!(
        "{}|{id}",
        at.to_rfc3339_opts(SecondsFormat::Secs, true)
    ))
}

/// The `(inserted_at, id)` a cursor names (`Cursor.decode/1`): any ISO 8601
/// timestamp with an offset, and a UUID.
pub fn decode_cursor(cursor: &str) -> Option<(DateTime<Utc>, Uuid)> {
    let payload = URL_SAFE_NO_PAD.decode(cursor).ok()?;
    let (at, id) = std::str::from_utf8(&payload).ok()?.split_once('|')?;
    let at = DateTime::parse_from_rfc3339(at).ok()?.with_timezone(&Utc);
    Some((at, Uuid::parse_str(id).ok()?))
}

/// Why `types` was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypesError {
    Unknown(Vec<String>),
    Empty,
}

/// The types to read: the catalog when `types` is absent, else `types`,
/// each of which must be in it (`EventFeed.types/1`).
pub fn types(requested: Option<Vec<String>>) -> Result<Vec<String>, TypesError> {
    let Some(requested) = requested else {
        return Ok(EVENT_CATALOG.iter().map(|t| (*t).to_owned()).collect());
    };
    if requested.is_empty() {
        return Err(TypesError::Empty);
    }
    let unknown: Vec<String> = requested
        .iter()
        .filter(|t| !EVENT_CATALOG.contains(&t.as_str()))
        .cloned()
        .collect();
    if unknown.is_empty() {
        Ok(requested)
    } else {
        Err(TypesError::Unknown(unknown))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_round_trips() {
        let at = DateTime::parse_from_rfc3339("2026-03-04T05:06:07Z")
            .unwrap_or_default()
            .with_timezone(&Utc);
        let id = Uuid::nil();
        let cursor = encode_cursor(at, id);
        assert_eq!(decode_cursor(&cursor), Some((at, id)));
        assert_eq!(decode_cursor("garbage"), None);
        assert_eq!(
            decode_cursor(&URL_SAFE_NO_PAD.encode("2026-03-04T05:06:07Z|not-a-uuid")),
            None
        );
    }

    #[test]
    fn types_default_to_the_catalog_and_refuse_others() {
        assert_eq!(types(None).map(|t| t.len()), Ok(EVENT_CATALOG.len()));
        assert_eq!(types(Some(vec![])), Err(TypesError::Empty));
        assert_eq!(
            types(Some(vec!["media_item.added".into(), "nope".into()])),
            Err(TypesError::Unknown(vec!["nope".into()]))
        );
    }
}

//! The calendar as an RFC 5545 iCalendar document: a port of Elixir's
//! `MydiaWeb.Calendar.ICS`.
//!
//! Only all-day `VEVENT`s. TEXT values escape `\`, `;`, `,` and newlines.
//! Content lines fold at 75 octets, counting the leading space of a
//! continuation line, and never split a UTF-8 codepoint (folding walks
//! codepoints, not graphemes). Every line ends in CRLF.

use chrono::{DateTime, Days, NaiveDate, Utc};

use crate::calendar::{CalendarEntry, EntryType};

const MAX_OCTETS: usize = 75;

/// The document for `entries`. `host` is the right-hand side of every `UID`
/// (the configured `server.url_host`), `origin` prefixes each event's
/// `URL` (`<origin>/media/<item id>`), `now` is the `DTSTAMP`.
pub fn encode(entries: &[CalendarEntry], host: &str, origin: &str, now: DateTime<Utc>) -> String {
    let stamp = now.format("%Y%m%dT%H%M%SZ").to_string();
    let mut out = String::new();
    for header in [
        "BEGIN:VCALENDAR",
        "VERSION:2.0",
        "PRODID:-//Mydia//Calendar//EN",
        "CALSCALE:GREGORIAN",
        "METHOD:PUBLISH",
        "X-WR-CALNAME:Mydia",
    ] {
        line(&mut out, header);
    }
    for entry in entries {
        event(&mut out, entry, host, origin, &stamp);
    }
    line(&mut out, "END:VCALENDAR");
    out
}

fn event(out: &mut String, entry: &CalendarEntry, host: &str, origin: &str, stamp: &str) {
    let end = entry
        .air_date
        .checked_add_days(Days::new(1))
        .unwrap_or(entry.air_date);
    line(out, "BEGIN:VEVENT");
    line(
        out,
        &format!(
            "UID:{}",
            escape(&format!(
                "mydia-{}-{}@{host}",
                entry.kind.as_str(),
                entry.id
            ))
        ),
    );
    line(out, &format!("DTSTAMP:{stamp}"));
    line(out, &format!("DTSTART;VALUE=DATE:{}", date(entry.air_date)));
    line(out, &format!("DTEND;VALUE=DATE:{}", date(end)));
    line(out, &format!("SUMMARY:{}", escape(&summary(entry))));
    line(
        out,
        &format!("DESCRIPTION:{}", escape(entry.status.label())),
    );
    // URL is a URI value, not TEXT, so it is not backslash-escaped.
    line(out, &format!("URL:{origin}/media/{}", entry.media_item_id));
    // An air date is not a meeting: keep it out of free/busy.
    line(out, "TRANSP:TRANSPARENT");
    line(out, "END:VEVENT");
}

fn summary(entry: &CalendarEntry) -> String {
    match entry.kind {
        EntryType::Episode => {
            let code = format!(
                "S{}E{}",
                pad(entry.season_number),
                pad(entry.episode_number)
            );
            match entry.title.as_deref() {
                None | Some("") => format!("{} · {code}", entry.media_item_title),
                Some(title) => format!("{} · {code} · {title}", entry.media_item_title),
            }
        }
        EntryType::Movie => entry
            .title
            .clone()
            .unwrap_or_else(|| entry.media_item_title.clone()),
    }
}

fn pad(n: Option<i32>) -> String {
    n.map_or_else(|| "00".to_owned(), |n| format!("{n:02}"))
}

fn date(d: NaiveDate) -> String {
    d.format("%Y%m%d").to_string()
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace(';', r"\;")
        .replace(',', "\\,")
        .replace("\r\n", "\\n")
        .replace(['\n', '\r'], "\\n")
}

/// Appends one content line, folded, with CRLF. The first physical line
/// holds up to 75 octets; each continuation is a space plus up to 74.
fn line(out: &mut String, content: &str) {
    let (head, mut rest) = split_at_octets(content, MAX_OCTETS);
    out.push_str(head);
    out.push_str("\r\n");
    while !rest.is_empty() {
        let (head, tail) = split_at_octets(rest, MAX_OCTETS - 1);
        out.push(' ');
        out.push_str(head);
        out.push_str("\r\n");
        rest = tail;
    }
}

/// Splits at the last codepoint boundary at or before `max` octets.
fn split_at_octets(text: &str, max: usize) -> (&str, &str) {
    if text.len() <= max {
        return (text, "");
    }
    let mut at = max;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    text.split_at(at)
}

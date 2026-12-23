//! Shifts every cue of a subtitle body by a fixed number of milliseconds
//! (`Mydia.Subtitles.Offset`).
//!
//! Only the timing part of a cue is rewritten: cue text often holds
//! timestamp-shaped substrings. A cue pushed before zero has its start
//! clamped to zero; one whose end also lands at or before zero is dropped.

use std::sync::LazyLock;

use regex::{Captures, Regex};

#[expect(
    clippy::expect_used,
    reason = "static patterns, exercised by the tests"
)]
fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static regex")
}

/// SRT: `00:01:23,456`.
static SRT_TIME: LazyLock<Regex> = LazyLock::new(|| re(r"(\d{2}):(\d{2}):(\d{2}),(\d{3})"));
/// VTT: `00:01:23.456` or `01:23.456` (hours optional).
static VTT_TIME: LazyLock<Regex> = LazyLock::new(|| re(r"(?:(\d+):)?(\d{2}):(\d{2})\.(\d{3})"));
/// ASS: `0:01:23.45` (single-digit hours, centiseconds).
static ASS_TIME: LazyLock<Regex> = LazyLock::new(|| re(r"(\d+):(\d{2}):(\d{2})\.(\d{2})"));
static SRT_BLOCKS: LazyLock<Regex> = LazyLock::new(|| re(r"\r?\n\r?\n"));
static VTT_BLOCKS: LazyLock<Regex> = LazyLock::new(|| re(r"\r?\n{2,}"));
static LINES: LazyLock<Regex> = LazyLock::new(|| re(r"\r?\n"));
static ASS_SECTION: LazyLock<Regex> = LazyLock::new(|| re(r"^\[(.+)\]\s*$"));

/// ASS event lines carry these ten fields by convention.
const ASS_EVENT_FIELDS: usize = 10;

/// Returns `content` with every cue moved by `offset_ms`. A zero offset or an
/// unknown format returns the input unchanged.
pub fn shift(content: &str, format: &str, offset_ms: i64) -> String {
    if offset_ms == 0 {
        return content.to_owned();
    }
    match format {
        "srt" => shift_srt(content, offset_ms),
        "vtt" => shift_vtt(content, offset_ms),
        "ass" => shift_ass(content, offset_ms),
        _ => content.to_owned(),
    }
}

fn shift_srt(content: &str, offset_ms: i64) -> String {
    let cues: Vec<String> = SRT_BLOCKS
        .split(content.trim_end())
        .filter(|b| !b.is_empty())
        .filter_map(|block| shift_srt_block(block, offset_ms))
        .enumerate()
        .map(|(i, (timing, text))| {
            if text.is_empty() {
                format!("{}\n{timing}", i + 1)
            } else {
                format!("{}\n{timing}\n{text}", i + 1)
            }
        })
        .collect();
    format!("{}\n", cues.join("\n\n"))
}

/// `(timing line, text)`, or `None` when the whole cue falls off the front of
/// the timeline. The cue number is discarded: the caller renumbers.
fn shift_srt_block(block: &str, offset_ms: i64) -> Option<(String, String)> {
    let trimmed = block.trim();
    let lines: Vec<&str> = LINES.split(trimmed).collect();
    let at = lines.iter().position(|l| l.contains("-->"))?;
    let timing = shift_timing_line(lines[at], offset_ms, &SRT_TIME, format_srt_time, parse_hms)?;
    Some((timing, lines[at + 1..].join("\n")))
}

fn shift_vtt(content: &str, offset_ms: i64) -> String {
    let blocks: Vec<String> = VTT_BLOCKS
        .split(content.trim_end())
        .filter(|b| !b.is_empty())
        .filter_map(|block| shift_vtt_block(block, offset_ms))
        .collect();
    format!("{}\n", blocks.join("\n\n"))
}

/// Blocks without a timing line (header, NOTE, STYLE, REGION) pass through.
/// The first line holding `-->` is the timing line, whatever the cue text
/// below it looks like.
fn shift_vtt_block(block: &str, offset_ms: i64) -> Option<String> {
    let mut lines: Vec<String> = LINES.split(block).map(str::to_owned).collect();
    let Some(at) = lines.iter().position(|l| l.contains("-->")) else {
        return Some(block.to_owned());
    };
    lines[at] = shift_timing_line(
        &lines[at],
        offset_ms,
        &VTT_TIME,
        format_vtt_time,
        parse_vtt_hms,
    )?;
    Some(lines.join("\n"))
}

/// The start and end of a `WebVTT` block in milliseconds, `None` when it has no
/// timing line.
pub(crate) fn vtt_times(block: &str) -> Option<(i64, i64)> {
    let timing = block.lines().find(|l| l.contains("-->"))?;
    let mut times = VTT_TIME.captures_iter(timing).map(|c| parse_vtt_hms(&c));
    Some((times.next()?, times.next()?))
}

/// Where `Start` and `End` sit in an `[Events]` `Format:` line.
#[derive(Debug, Clone, Copy)]
enum AssMapping {
    Usable {
        start: usize,
        end: usize,
        count: usize,
    },
    Unusable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    None,
    Events,
    Other,
}

fn shift_ass(content: &str, offset_ms: i64) -> String {
    let mut section = Section::None;
    let mut mapping = AssMapping::Usable {
        start: 1,
        end: 2,
        count: ASS_EVENT_FIELDS,
    };
    let mut out: Vec<String> = Vec::new();
    for line in LINES.split(content) {
        if let Some(c) = ASS_SECTION.captures(line) {
            section = if c[1].trim().eq_ignore_ascii_case("events") {
                Section::Events
            } else {
                Section::Other
            };
            out.push(line.to_owned());
        } else if line.starts_with("Format:") {
            if section == Section::Events {
                mapping = parse_ass_format(line);
            }
            out.push(line.to_owned());
        } else if line.starts_with("Dialogue:") || line.starts_with("Comment:") {
            if let Some(shifted) = shift_ass_event(line, mapping, offset_ms) {
                out.push(shifted);
            }
        } else {
            out.push(line.to_owned());
        }
    }
    out.join("\n")
}

fn parse_ass_format(line: &str) -> AssMapping {
    let rest = line.strip_prefix("Format:").unwrap_or(line);
    let fields: Vec<String> = rest.split(',').map(|f| f.trim().to_lowercase()).collect();
    let start = fields.iter().position(|f| f == "start");
    let end = fields.iter().position(|f| f == "end");
    match (start, end) {
        (Some(start), Some(end)) => AssMapping::Usable {
            start,
            end,
            count: fields.len(),
        },
        _ => AssMapping::Unusable,
    }
}

/// `None` drops the line. The text field keeps its commas because the line
/// splits into exactly the declared number of fields.
fn shift_ass_event(line: &str, mapping: AssMapping, offset_ms: i64) -> Option<String> {
    let AssMapping::Usable { start, end, count } = mapping else {
        return Some(line.to_owned());
    };
    let mut fields: Vec<String> = line.splitn(count, ',').map(str::to_owned).collect();
    if fields.len() != count {
        return Some(line.to_owned());
    }
    let (Some(start_ms), Some(end_ms)) = (
        fields.get(start).and_then(|f| parse_ass_field(f)),
        fields.get(end).and_then(|f| parse_ass_field(f)),
    ) else {
        return Some(line.to_owned());
    };
    let new_end = end_ms + offset_ms;
    if new_end <= 0 {
        return None;
    }
    fields[start] = format_ass_time((start_ms + offset_ms).max(0));
    fields[end] = format_ass_time(new_end.max(0));
    Some(fields.join(","))
}

fn parse_ass_field(field: &str) -> Option<i64> {
    let c = ASS_TIME.captures(field)?;
    Some(hms_ms(&c[1], &c[2], &c[3]) + num(&c[4]) * 10)
}

/// Rewrites every timestamp on a timing line; `None` when the last one (the
/// cue's end) lands at or before zero.
fn shift_timing_line(
    line: &str,
    offset_ms: i64,
    regex: &Regex,
    format: fn(i64) -> String,
    parse: fn(&Captures<'_>) -> i64,
) -> Option<String> {
    let times: Vec<i64> = regex
        .captures_iter(line)
        .map(|c| parse(&c) + offset_ms)
        .collect();
    if times.last().is_some_and(|t| *t <= 0) {
        return None;
    }
    let mut next = times.into_iter();
    Some(
        regex
            .replace_all(line, |_: &Captures<'_>| {
                format(next.next().unwrap_or(0).max(0))
            })
            .into_owned(),
    )
}

fn num(text: &str) -> i64 {
    text.parse().unwrap_or(0)
}

fn hms_ms(h: &str, m: &str, s: &str) -> i64 {
    num(h) * 3_600_000 + num(m) * 60_000 + num(s) * 1_000
}

fn parse_hms(c: &Captures<'_>) -> i64 {
    hms_ms(&c[1], &c[2], &c[3]) + num(&c[4])
}

fn parse_vtt_hms(c: &Captures<'_>) -> i64 {
    let hours = c.get(1).map_or("0", |m| m.as_str());
    hms_ms(hours, &c[2], &c[3]) + num(&c[4])
}

fn break_down(ms: i64) -> (i64, i64, i64, i64) {
    let ms = ms.max(0);
    (
        ms / 3_600_000,
        ms % 3_600_000 / 60_000,
        ms % 60_000 / 1_000,
        ms % 1_000,
    )
}

fn format_srt_time(ms: i64) -> String {
    let (h, m, s, milli) = break_down(ms);
    format!("{h:02}:{m:02}:{s:02},{milli:03}")
}

fn format_vtt_time(ms: i64) -> String {
    let (h, m, s, milli) = break_down(ms);
    format!("{h:02}:{m:02}:{s:02}.{milli:03}")
}

fn format_ass_time(ms: i64) -> String {
    let (h, m, s, milli) = break_down(ms);
    format!("{h}:{m:02}:{s:02}.{:02}", milli / 10)
}
